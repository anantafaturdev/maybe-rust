//! The web server. One thread talks to the browsers. Everything that waits for the database, or calculates,
//! runs on a small pool of other threads, which stop when there is nothing to do.

mod access;
mod account_form;
mod accounts;
mod api;
mod api_keys;
mod assets;
mod budgets;
mod categories;
mod chat_job;
mod chats;
mod dashboard;
mod enrich_job;
mod exports;
mod gmail_job;
mod imports;
mod invitations;
mod layout;
mod limits;
mod live;
mod markdown;
mod oauth;
mod onboarding;
mod plaid;
mod prices_job;
mod properties;
mod request;
mod rules;
mod settings;
mod tags;
mod trades;
mod transaction_form;
mod transactions;
mod transfers;
mod two_factor;
mod ui;
mod valuations;
mod worker;

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware::from_fn;
use axum::routing::MethodFilter;
use tokio::net::TcpListener;
use tokio::runtime::{Builder, Handle};
use tokio::signal::unix::{SignalKind, signal};

use crate::ai::Ai;
use crate::auth::token::Secret;
use crate::config::Config;
use crate::db::{Database, Pool};
use crate::error::{Error, Result};
use crate::mail::Mailer;
use crate::model::account::KINDS;
use crate::model::{period, sync};
use crate::prices::Prices;
use crate::storage::Storage;
use assets::Assets;
use request::{Handler, on};

/// One for the writing database connection, two for the reading ones.
const WORKERS: usize = 3;

struct App {
    db: Pool,
    secret: Secret,
    config: Config,
    mailer: Mailer,
    assets: Assets,
    prices: Prices,
    /// The chat, categories and merchants are only there with this.
    ai: Option<Ai>,
    storage: Storage,
    /// The file of rules of the Gmail import.
    gmail_rules: PathBuf,
    /// Wakes the worker.
    bell: worker::Bell,
    /// Wakes the thread that answers in the chat.
    chat_bell: worker::Bell,
    live: live::Live,
    /// How often programs asked.
    limits: limits::Limits,
}

/// Runs until the process is asked to stop. Creates the database file if there is none.
pub fn serve(file: &Path, config: Config) -> Result<()> {
    let database = if file.try_exists()? {
        Database::open(file)?
    } else {
        let database = Database::create(file)?;
        println!("created a new, empty database: {}", file.display());
        database
    };
    database
        .check_writable()
        .map_err(|error| error.at(file.display()))?;
    database.add_app_tables()?;
    let db = Pool::new(database);
    // Rails leaves an account without balances until something in it changes. The import copies it like that.
    if let Some(done) = sync::update_missing(&db, period::today(None))? {
        println!("holdings that were missing: {}", done.holdings);
        println!("balances that were missing: {}", done.balances);
        println!("transfers that were found: {}", done.transfers);
    }
    let mut secret_file = file.as_os_str().to_owned();
    secret_file.push(".secret");
    let secret = Secret::load(Path::new(&secret_file))?;
    let token_key = secret.derive(crate::model::plaid::TOKEN_KEY);
    db.write(|db| crate::model::plaid::seal_tokens(db, &token_key))?;
    let runtime = Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(WORKERS)
        .build()?;
    let storage = match config.bucket.clone() {
        Some(bucket) => Storage::Bucket(bucket),
        None => {
            let folder = config.storage.clone();
            Storage::Folder(folder.unwrap_or_else(|| file.with_file_name("storage")))
        }
    };
    let rules = config.gmail.as_ref().and_then(|gmail| gmail.rules.clone());
    let rules = rules.unwrap_or_else(|| file.with_file_name("gmail.json"));
    runtime.block_on(run(db, secret, config, storage, rules))
}

/// Whether the web server on this machine answers. The container has no other program that could ask.
pub fn check_health(port: u16) -> Result<bool> {
    let timeout = Duration::from_secs(3);
    let mut connection = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), timeout)?;
    connection.set_read_timeout(Some(timeout))?;
    connection.write_all(b"GET /up HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut answer = String::new();
    connection.read_to_string(&mut answer)?;
    Ok(answer.starts_with("HTTP/1.1 200 "))
}

async fn run(
    db: Pool,
    secret: Secret,
    config: Config,
    storage: Storage,
    gmail_rules: PathBuf,
) -> Result<()> {
    let address = SocketAddr::from((Ipv4Addr::UNSPECIFIED, config.port));
    let app = Arc::new(App {
        db,
        secret,
        mailer: Mailer::new(&config, Handle::current())?,
        assets: Assets::load(config.assets.as_deref())?,
        prices: Prices::new(&config),
        ai: config.ai.as_ref().map(Ai::new),
        storage,
        gmail_rules,
        bell: worker::Bell::default(),
        chat_bell: worker::Bell::default(),
        live: live::Live::default(),
        limits: limits::Limits::default(),
        config,
    });
    let listener = TcpListener::bind(address)
        .await
        .map_err(|error| Error::from(error).at(address))?;
    let address = listener.local_addr()?;
    // After the port is ours, so that a second start of the app does not do the jobs of the first.
    worker::start(app.clone())?;
    println!("listening on {address}, as {}", app.config.base_url);

    // Forms can only send GET and POST. `prepare` turns a POST into the method that the form means, which must
    // happen before the address is looked up, so the routes are inside.
    let service = Router::new()
        .fallback_service(routes().with_state(app.clone()))
        .layer(from_fn(request::prepare))
        .layer(DefaultBodyLimit::max(request::MAX_UPLOAD))
        .into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, service)
        .with_graceful_shutdown(async move {
            stop_signal().await;
            app.live.stop();
        })
        .await?;
    Ok(())
}

fn routes() -> Router<Arc<App>> {
    use Handler::{Public, SignedIn};
    const GET: MethodFilter = MethodFilter::GET;
    const POST: MethodFilter = MethodFilter::POST;
    const PUT: MethodFilter = MethodFilter::PUT;
    const PATCH: MethodFilter = MethodFilter::PATCH;
    const DELETE: MethodFilter = MethodFilter::DELETE;

    let mut router = Router::new();
    for path in KINDS.iter().map(|kind| kind.path) {
        // These have a form with several steps.
        if path == "properties" {
            continue;
        }
        router = router
            .route(
                &format!("/{path}"),
                on(POST, SignedIn(account_form::create)),
            )
            .route(
                &format!("/{path}/new"),
                on(GET, SignedIn(account_form::new)),
            )
            .route(
                &format!("/{path}/{{id}}"),
                on(PATCH, SignedIn(account_form::update)),
            )
            .route(
                &format!("/{path}/{{id}}/edit"),
                on(GET, SignedIn(account_form::edit)),
            );
    }
    router = router
        .route("/budgets", on(GET, SignedIn(budgets::index)))
        .route("/budgets/picker", on(GET, SignedIn(budgets::picker)))
        .route(
            "/budgets/{month}",
            on(GET, SignedIn(budgets::show)).merge(on(PATCH, SignedIn(budgets::update))),
        )
        .route("/budgets/{month}/edit", on(GET, SignedIn(budgets::edit)))
        .route(
            "/budgets/{month}/budget_categories",
            on(GET, SignedIn(budgets::categories)),
        )
        .route(
            "/budgets/{month}/budget_categories/{id}",
            on(GET, SignedIn(budgets::category))
                .merge(on(PATCH, SignedIn(budgets::update_category))),
        )
        .route("/budget_compare", on(GET, SignedIn(budgets::compare)))
        .route(
            "/categories",
            on(GET, SignedIn(categories::index)).merge(on(POST, SignedIn(categories::create))),
        )
        .route("/categories/new", on(GET, SignedIn(categories::new)))
        .route(
            "/categories/destroy_all",
            on(DELETE, SignedIn(categories::delete_all)),
        )
        .route(
            "/categories/bootstrap",
            on(POST, SignedIn(categories::defaults)),
        )
        .route(
            "/categories/{id}",
            on(PATCH, SignedIn(categories::update)).merge(on(DELETE, SignedIn(categories::delete))),
        )
        .route("/categories/{id}/edit", on(GET, SignedIn(categories::edit)))
        .route(
            "/categories/{id}/deletions/new",
            on(GET, SignedIn(categories::deletion_page)),
        )
        .route(
            "/categories/{id}/deletions",
            on(POST, SignedIn(categories::replace)),
        )
        .route(
            "/tags",
            on(GET, SignedIn(tags::index)).merge(on(POST, SignedIn(tags::create))),
        )
        .route("/tags/new", on(GET, SignedIn(tags::new)))
        .route("/tags/destroy_all", on(DELETE, SignedIn(tags::delete_all)))
        .route(
            "/tags/{id}",
            on(PATCH, SignedIn(tags::update)).merge(on(DELETE, SignedIn(tags::delete))),
        )
        .route("/tags/{id}/edit", on(GET, SignedIn(tags::edit)))
        .route(
            "/tags/{id}/deletions/new",
            on(GET, SignedIn(tags::deletion_page)),
        )
        .route("/tags/{id}/deletions", on(POST, SignedIn(tags::replace)))
        .route(
            "/imports",
            on(GET, SignedIn(imports::index)).merge(on(POST, SignedIn(imports::create))),
        )
        .route("/imports/new", on(GET, SignedIn(imports::new)))
        .route(
            "/family_exports",
            on(GET, SignedIn(exports::index)).merge(on(POST, SignedIn(exports::create))),
        )
        .route("/family_exports/new", on(GET, SignedIn(exports::new)))
        .route(
            "/family_exports/{id}/download",
            on(GET, SignedIn(exports::download)),
        )
        .route(
            "/imports/{id}",
            on(GET, SignedIn(imports::show_import)).merge(on(DELETE, SignedIn(imports::delete))),
        )
        .route(
            "/imports/{id}/upload",
            on(GET, SignedIn(imports::upload_page)).merge(on(PATCH, SignedIn(imports::upload))),
        )
        .route(
            "/imports/{id}/upload/sample_csv",
            on(GET, SignedIn(imports::sample_csv)),
        )
        .route(
            "/imports/{id}/configuration",
            on(GET, SignedIn(imports::configuration_page))
                .merge(on(PATCH, SignedIn(imports::configure))),
        )
        .route(
            "/imports/{id}/apply_template",
            on(PUT, SignedIn(imports::apply_template)),
        )
        .route("/imports/{id}/clean", on(GET, SignedIn(imports::clean)))
        .route(
            "/imports/{id}/rows/{row}",
            on(GET, SignedIn(imports::show_row)).merge(on(PATCH, SignedIn(imports::update_row))),
        )
        .route(
            "/imports/{id}/confirm",
            on(GET, SignedIn(imports::confirm_page)),
        )
        .route(
            "/imports/{id}/mappings/{mapping}",
            on(PATCH, SignedIn(imports::update_mapping)),
        )
        .route(
            "/imports/{id}/publish",
            on(POST, SignedIn(imports::publish)),
        )
        .route("/imports/{id}/revert", on(PUT, SignedIn(imports::revert)))
        .route(
            "/family_merchants",
            on(GET, SignedIn(tags::merchants)).merge(on(POST, SignedIn(tags::create_merchant))),
        )
        .route(
            "/family_merchants/new",
            on(GET, SignedIn(tags::new_merchant)),
        )
        .route(
            "/family_merchants/{id}",
            on(PATCH, SignedIn(tags::update_merchant))
                .merge(on(DELETE, SignedIn(tags::delete_merchant))),
        )
        .route(
            "/family_merchants/{id}/edit",
            on(GET, SignedIn(tags::edit_merchant)),
        )
        .route(
            "/rules",
            on(GET, SignedIn(rules::index)).merge(on(POST, SignedIn(rules::create))),
        )
        .route("/rules/new", on(GET, SignedIn(rules::new)))
        .route(
            "/rules/destroy_all",
            on(DELETE, SignedIn(rules::delete_all)),
        )
        .route(
            "/rules/{id}",
            on(PATCH, SignedIn(rules::update)).merge(on(DELETE, SignedIn(rules::delete))),
        )
        .route("/rules/{id}/edit", on(GET, SignedIn(rules::edit)))
        .route("/rules/{id}/confirm", on(GET, SignedIn(rules::confirm)))
        .route("/rules/{id}/apply", on(POST, SignedIn(rules::apply)))
        .route(
            "/chats",
            on(GET, SignedIn(chats::index)).merge(on(POST, SignedIn(chats::create))),
        )
        .route("/chats/new", on(GET, SignedIn(chats::new)))
        .route(
            "/chats/{id}",
            on(GET, SignedIn(chats::show_chat))
                .merge(on(PATCH, SignedIn(chats::update)))
                .merge(on(DELETE, SignedIn(chats::delete))),
        )
        .route("/chats/{id}/edit", on(GET, SignedIn(chats::edit)))
        .route("/chats/{id}/retry", on(POST, SignedIn(chats::retry)))
        .route("/chats/{id}/messages", on(POST, SignedIn(chats::say)))
        .route("/", on(GET, SignedIn(dashboard::home)))
        .route(
            "/accountable_sparklines/{kind}",
            on(GET, SignedIn(dashboard::kind_sparkline)),
        )
        .route("/plaid_items", on(POST, SignedIn(plaid::create)))
        .route("/plaid_items/new", on(GET, SignedIn(plaid::new)))
        .route("/plaid_items/{id}", on(DELETE, SignedIn(plaid::delete)))
        .route("/plaid_items/{id}/edit", on(GET, SignedIn(plaid::edit)))
        .route(
            "/plaid_items/{id}/sync",
            on(POST, SignedIn(plaid::sync_item)),
        )
        .route("/webhooks/plaid", on(POST, Public(plaid::webhook_us)))
        .route("/webhooks/plaid_eu", on(POST, Public(plaid::webhook_eu)))
        .route("/accounts", on(GET, SignedIn(accounts::index)))
        .route("/accounts/new", on(GET, SignedIn(account_form::kinds)))
        .route("/accounts/sync_all", on(POST, SignedIn(accounts::sync_all)))
        .route(
            "/accounts/{id}",
            on(GET, SignedIn(accounts::show)).merge(on(DELETE, SignedIn(accounts::delete))),
        )
        .route("/accounts/{id}/sync", on(POST, SignedIn(accounts::sync)))
        .route(
            "/accounts/{id}/toggle_active",
            on(PATCH, SignedIn(accounts::toggle)),
        )
        .route("/currencies/{code}", on(GET, SignedIn(accounts::currency)))
        .route("/properties", on(POST, SignedIn(properties::create)))
        .route("/properties/new", on(GET, SignedIn(properties::new)))
        .route("/properties/{id}", on(PATCH, SignedIn(properties::update)))
        .route("/properties/{id}/edit", on(GET, SignedIn(properties::edit)))
        .route(
            "/properties/{id}/balances",
            on(GET, SignedIn(properties::value)),
        )
        .route(
            "/properties/{id}/update_balances",
            on(PATCH, SignedIn(properties::update_value)),
        )
        .route(
            "/properties/{id}/address",
            on(GET, SignedIn(properties::address)),
        )
        .route(
            "/properties/{id}/update_address",
            on(PATCH, SignedIn(properties::update_address)),
        )
        .route("/valuations", on(POST, SignedIn(valuations::create)))
        .route("/valuations/new", on(GET, SignedIn(valuations::new)))
        .route(
            "/valuations/confirm_create",
            on(POST, SignedIn(valuations::confirm_new)),
        )
        .route(
            "/valuations/{id}",
            on(GET, SignedIn(valuations::show))
                .merge(on(PATCH, SignedIn(valuations::update)))
                .merge(on(DELETE, SignedIn(valuations::delete))),
        )
        .route(
            "/valuations/{id}/confirm_update",
            on(POST, SignedIn(valuations::confirm_change)),
        )
        .route("/trades", on(POST, SignedIn(trades::create)))
        .route("/trades/new", on(GET, SignedIn(trades::new)))
        .route(
            "/trades/{id}",
            on(GET, SignedIn(trades::show))
                .merge(on(PATCH, SignedIn(trades::update)))
                .merge(on(DELETE, SignedIn(trades::delete))),
        )
        .route("/holdings", on(GET, SignedIn(trades::holdings)))
        .route(
            "/holdings/{id}",
            on(GET, SignedIn(trades::holding)).merge(on(DELETE, SignedIn(trades::delete_holding))),
        )
        .route(
            "/accounts/{id}/sparkline",
            on(GET, SignedIn(dashboard::account_sparkline)),
        )
        .route("/current_session", on(PUT, SignedIn(layout::save_tab)))
        .route("/sessions/new", on(GET, Public(access::sign_in_page)))
        .route("/sessions", on(POST, Public(access::sign_in)))
        .route("/sessions/{id}", on(DELETE, SignedIn(access::sign_out)))
        .route("/registration/new", on(GET, Public(access::sign_up_page)))
        .route("/registration", on(POST, Public(access::sign_up)))
        .route("/password_reset/new", on(GET, Public(access::forgot_page)))
        .route("/password_reset/edit", on(GET, Public(access::reset_page)))
        .route(
            "/password_reset",
            on(POST, Public(access::forgot)).merge(on(PATCH, Public(access::reset))),
        )
        .route(
            "/email_confirmation/new",
            on(GET, Public(access::confirm_email)),
        )
        .route("/mfa/new", on(GET, SignedIn(two_factor::setup_page)))
        .route("/mfa", on(POST, SignedIn(two_factor::enable)))
        .route("/mfa/disable", on(DELETE, SignedIn(two_factor::disable)))
        .route(
            "/mfa/verify",
            on(GET, Public(two_factor::code_page)).merge(on(POST, Public(two_factor::check_code))),
        )
        .route("/onboarding", on(GET, SignedIn(onboarding::profile)))
        .route(
            "/onboarding/preferences",
            on(GET, SignedIn(onboarding::preferences)),
        )
        .route("/onboarding/goals", on(GET, SignedIn(onboarding::goals)))
        .route(
            "/users/{id}",
            on(PATCH, SignedIn(settings::update_user))
                .merge(on(DELETE, SignedIn(settings::delete_user))),
        )
        .route("/users/{id}/reset", on(DELETE, SignedIn(settings::reset)))
        .route(
            "/users/{id}/profile_image",
            on(GET, SignedIn(settings::profile_image)),
        )
        .route(
            "/settings/api_key",
            on(GET, SignedIn(api_keys::show_key))
                .merge(on(POST, SignedIn(api_keys::create)))
                .merge(on(DELETE, SignedIn(api_keys::revoke))),
        )
        .route("/settings/api_key/new", on(GET, SignedIn(api_keys::new)))
        .route(
            "/settings/hosting/clear_cache",
            on(DELETE, SignedIn(settings::clear_cache)),
        )
        .route("/api/v1/accounts", on(GET, Public(api::accounts)))
        .route("/api/v1/auth/signup", on(POST, Public(api::auth::signup)))
        .route("/api/v1/auth/login", on(POST, Public(api::auth::login)))
        .route("/api/v1/auth/refresh", on(POST, Public(api::auth::refresh)))
        .route(
            "/oauth/authorize",
            on(GET, SignedIn(oauth::consent_page))
                .merge(on(POST, SignedIn(oauth::allow)))
                .merge(on(DELETE, SignedIn(oauth::deny))),
        )
        .route("/oauth/token", on(POST, Public(oauth::token)))
        .route("/oauth/revoke", on(POST, Public(oauth::revoke)))
        .route(
            "/oauth/applications",
            on(GET, SignedIn(oauth::applications)).merge(on(POST, SignedIn(oauth::register))),
        )
        .route(
            "/oauth/applications/{id}",
            on(DELETE, SignedIn(oauth::unregister)),
        )
        .route(
            "/oauth/authorized_applications",
            on(GET, SignedIn(oauth::authorized)),
        )
        .route(
            "/oauth/authorized_applications/{id}",
            on(DELETE, SignedIn(oauth::withdraw)),
        )
        .route("/api/v1/usage", on(GET, Public(api::usage)))
        .route(
            "/api/v1/transactions",
            on(GET, Public(api::transactions)).merge(on(POST, Public(api::create))),
        )
        .route(
            "/api/v1/transactions/{id}",
            on(GET, Public(api::show))
                .merge(on(PUT.or(PATCH), Public(api::update)))
                .merge(on(DELETE, Public(api::delete))),
        )
        .route(
            "/api/v1/chats",
            on(GET, Public(api::chats::index)).merge(on(POST, Public(api::chats::create))),
        )
        .route(
            "/api/v1/chats/{id}",
            on(GET, Public(api::chats::show))
                .merge(on(PUT.or(PATCH), Public(api::chats::update)))
                .merge(on(DELETE, Public(api::chats::delete))),
        )
        .route(
            "/api/v1/chats/{chat_id}/messages",
            on(POST, Public(api::chats::say)),
        )
        .route(
            "/api/v1/chats/{chat_id}/messages/retry",
            on(POST, Public(api::chats::retry)),
        )
        .route(
            "/api/{*rest}",
            on(
                GET.or(POST).or(PUT).or(PATCH).or(DELETE),
                Public(api::unknown),
            ),
        )
        .route(
            "/settings/profile",
            on(GET, SignedIn(settings::profile))
                .merge(on(DELETE, SignedIn(settings::remove_member))),
        )
        .route(
            "/settings/preferences",
            on(GET, SignedIn(settings::preferences)),
        )
        .route("/settings/security", on(GET, SignedIn(settings::security)))
        .route(
            "/settings/hosting",
            on(GET, SignedIn(settings::hosting))
                .merge(on(PATCH, SignedIn(settings::update_hosting))),
        )
        .route("/invitations/new", on(GET, SignedIn(invitations::form)))
        .route("/invitations", on(POST, SignedIn(invitations::create)))
        .route(
            "/invitations/{id}",
            on(DELETE, SignedIn(invitations::delete)),
        )
        .route(
            "/invitations/{id}/accept",
            on(GET, Public(invitations::accept)),
        )
        .route(
            "/invite_codes",
            on(GET, SignedIn(invitations::codes))
                .merge(on(POST, SignedIn(invitations::create_code))),
        )
        .route(
            "/users/{id}/rule_prompt_settings",
            on(PATCH, SignedIn(settings::answer_rule_offer)),
        )
        .route(
            "/transactions",
            on(GET, SignedIn(transactions::index))
                .merge(on(POST, SignedIn(transaction_form::create))),
        )
        .route(
            "/transactions/new",
            on(GET, SignedIn(transaction_form::new)),
        )
        .route(
            "/transactions/reorder",
            on(POST, SignedIn(transactions::reorder)),
        )
        .route(
            "/transactions/bulk_update/new",
            on(GET, SignedIn(transactions::edit_many)),
        )
        .route(
            "/transactions/bulk_update",
            on(POST, SignedIn(transactions::update_many)),
        )
        .route(
            "/transactions/bulk_deletion",
            on(POST, SignedIn(transactions::delete_many)),
        )
        .route(
            "/transactions/{id}",
            on(GET, SignedIn(transaction_form::show))
                .merge(on(PATCH, SignedIn(transaction_form::update)))
                .merge(on(DELETE, SignedIn(transaction_form::delete))),
        )
        .route(
            "/transactions/{id}/category",
            on(GET, SignedIn(transaction_form::category_menu)),
        )
        .route("/transfers", on(POST, SignedIn(transfers::create)))
        .route("/transfers/new", on(GET, SignedIn(transfers::new)))
        .route(
            "/transfers/{id}",
            on(GET, SignedIn(transfers::show))
                .merge(on(PATCH, SignedIn(transfers::update)))
                .merge(on(DELETE, SignedIn(transfers::remove))),
        )
        .route(
            "/transactions/{id}/transfer_match/new",
            on(GET, SignedIn(transfers::match_page)),
        )
        .route(
            "/transactions/{id}/transfer_match",
            on(POST, SignedIn(transfers::create_match)),
        )
        .route("/assets/{*file}", axum::routing::get(assets::serve))
        .route("/up", axum::routing::get(|| async { "ok" }))
        .route("/live", axum::routing::get(live::connect))
        .route(
            "/{*other}",
            on(
                GET.or(POST).or(PUT).or(PATCH).or(DELETE),
                SignedIn(access::missing),
            ),
        );
    router
}

async fn stop_signal() {
    let (Ok(mut interrupt), Ok(mut terminate)) = (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
    ) else {
        return std::future::pending().await;
    };
    std::future::poll_fn(|context| {
        let stop =
            interrupt.poll_recv(context).is_ready() | terminate.poll_recv(context).is_ready();
        if stop {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
}
