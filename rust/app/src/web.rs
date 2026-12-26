//! The web server. One thread talks to the browsers. Everything that waits for the database, or calculates,
//! runs on a small pool of other threads, which stop when there is nothing to do.

mod access;
mod assets;
mod dashboard;
mod invitations;
mod layout;
mod onboarding;
mod request;
mod settings;
mod transfers;
mod two_factor;
mod ui;

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::middleware::from_fn;
use axum::routing::MethodFilter;
use tokio::net::TcpListener;
use tokio::runtime::{Builder, Handle};
use tokio::signal::unix::{SignalKind, signal};

use crate::auth::token::Secret;
use crate::config::Config;
use crate::db::{Database, Pool};
use crate::error::{Error, Result};
use crate::mail::Mailer;
use crate::model::{period, sync};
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
    let runtime = Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(WORKERS)
        .build()?;
    runtime.block_on(run(db, secret, config))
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

async fn run(db: Pool, secret: Secret, config: Config) -> Result<()> {
    let address = SocketAddr::from((Ipv4Addr::UNSPECIFIED, config.port));
    let app = Arc::new(App {
        db,
        secret,
        mailer: Mailer::new(&config, Handle::current())?,
        assets: Assets::load(config.assets.as_deref())?,
        config,
    });
    let listener = TcpListener::bind(address)
        .await
        .map_err(|error| Error::from(error).at(address))?;
    let address = listener.local_addr()?;
    println!("listening on {address}, as {}", app.config.base_url);

    // Forms can only send GET and POST. `prepare` turns a POST into the method that the form means, which must
    // happen before the address is looked up, so the routes are inside.
    let service = Router::new()
        .fallback_service(routes().with_state(app))
        .layer(from_fn(request::prepare))
        .into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, service)
        .with_graceful_shutdown(stop_signal())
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

    Router::new()
        .route("/", on(GET, SignedIn(dashboard::home)))
        .route(
            "/accountable_sparklines/{kind}",
            on(GET, SignedIn(dashboard::kind_sparkline)),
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
        .route("/users/{id}", on(PATCH, SignedIn(settings::update_user)))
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
        .route(
            "/{*other}",
            on(
                GET.or(POST).or(PUT).or(PATCH).or(DELETE),
                SignedIn(access::missing),
            ),
        )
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
