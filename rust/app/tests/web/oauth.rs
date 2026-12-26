//! OAuth with PKCE, and the sign-in of the mobile app under `/api/v1/auth`.

use serde_json::{Value, json};

use super::api::{call, json_of};
use super::{ACCOUNTS, Browser, PEOPLE, Page, Server};

/// The example of RFC 7636.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const BACK: &str = "maybe://oauth/callback";

/// A public client, as the mobile app is one.
const CLIENT: &str = "
    INSERT INTO oauth_applications (name, uid, secret, redirect_uri, scopes, confidential, created_at, updated_at)
    VALUES ('Phone <app>', 'phone', '', 'maybe://oauth/callback', 'read read_write', 0, '', '');";

fn start(name: &str, more: &str) -> Server {
    Server::start(name, &format!("{PEOPLE}{ACCOUNTS}{CLIENT}{more}"))
}

fn program(server: &Server, method: &str, path: &str, headers: &str, body: &Value) -> Page {
    let body = match body {
        Value::Null => String::new(),
        body => body.to_string(),
    };
    server
        .browser()
        .send_as(method, path, headers, "application/json", &body)
}

fn asked(challenge: &str) -> Vec<(&'static str, String)> {
    vec![
        ("client_id", "phone".to_owned()),
        ("redirect_uri", BACK.to_owned()),
        ("response_type", "code".to_owned()),
        ("scope", "read".to_owned()),
        ("state", "a b&c".to_owned()),
        ("code_challenge", challenge.to_owned()),
        ("code_challenge_method", "S256".to_owned()),
    ]
}

fn address(fields: &[(&str, String)]) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish();
    format!("/oauth/authorize?{query}")
}

/// The signed-in person says yes, and the code comes back.
fn consent(browser: &mut Browser) -> String {
    let fields = asked(CHALLENGE);
    let form: Vec<_> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let page = browser.post("/oauth/authorize", &form);
    assert_eq!(page.status, 303, "{}", page.body);
    let (to, query) = page.location.split_once('?').unwrap();
    assert_eq!(to, BACK);
    let found: Vec<_> = form_urlencoded::parse(query.as_bytes()).collect();
    assert!(found.contains(&("state".into(), "a b&c".into())));
    let code = found.iter().find(|(name, _)| name == "code").unwrap();
    code.1.to_string()
}

fn exchange(server: &Server, code: &str, verifier: &str) -> (u16, Value) {
    let body = json!({
        "grant_type": "authorization_code", "client_id": "phone", "redirect_uri": BACK,
        "code": code, "code_verifier": verifier,
    });
    let page = program(server, "POST", "/oauth/token", "", &body);
    (page.status, json_of(&page))
}

fn accounts_with(server: &Server, token: &str) -> u16 {
    let headers = format!("Authorization: Bearer {token}\r\n");
    program(server, "GET", "/api/v1/accounts", &headers, &Value::Null).status
}

#[test]
fn a_code_becomes_a_token_only_with_its_verifier() {
    let server = start("oauth-code", "");
    let signed_out = server.browser().get(&address(&asked(CHALLENGE)));
    assert_eq!(signed_out.location, "/sessions/new");
    let mut browser = server.signed_in("admin@one.test");
    let page = browser.get(&address(&asked(CHALLENGE)));
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("Phone &#60;app&#62;") || page.body.contains("Phone &lt;app&gt;"));

    let code = consent(&mut browser);
    assert_eq!(exchange(&server, &code, "wrong").0, 400);
    let (status, tokens) = exchange(&server, &code, VERIFIER);
    assert_eq!(status, 200, "{tokens}");
    assert_eq!(
        (
            &tokens["token_type"],
            &tokens["scope"],
            &tokens["expires_in"]
        ),
        (&json!("Bearer"), &json!("read"), &json!(31_536_000))
    );
    // A code works once.
    let (status, again) = exchange(&server, &code, VERIFIER);
    assert_eq!((status, &again["error"]), (400, &json!("invalid_grant")));
    // Only hashes are kept.
    let token = tokens["access_token"].as_str().unwrap();
    let kept = format!("SELECT count(*) FROM oauth_access_tokens WHERE token = '{token}'");
    assert_eq!(server.value(&kept), 0);

    assert_eq!(accounts_with(&server, token), 200);
    assert_eq!(accounts_with(&server, "wrong"), 401);
    let headers = format!("Authorization: Bearer {token}\r\n");
    let new = json!({ "transaction": {} });
    let page = program(&server, "POST", "/api/v1/transactions", &headers, &new);
    assert_eq!(page.status, 403);
    let page = program(&server, "GET", "/api/v1/usage", &headers, &Value::Null);
    assert_eq!(json_of(&page)["authentication_method"], "oauth");

    // A refresh token gives new ones, and the old ones stop.
    let refresh = json!({ "grant_type": "refresh_token", "client_id": "phone",
                          "refresh_token": tokens["refresh_token"] });
    let page = program(&server, "POST", "/oauth/token", "", &refresh);
    assert_eq!(page.status, 200, "{}", page.body);
    let next = json_of(&page)["access_token"].as_str().unwrap().to_owned();
    assert_eq!(accounts_with(&server, token), 401);
    assert_eq!(
        program(&server, "POST", "/oauth/token", "", &refresh).status,
        400
    );
    assert_eq!(accounts_with(&server, &next), 200);

    // A program can end its own tokens.
    let revoke = json!({ "client_id": "phone", "token": "unknown" });
    assert_eq!(
        program(&server, "POST", "/oauth/revoke", "", &revoke).status,
        200
    );

    // The person takes the access back.
    let list = browser.get("/oauth/authorized_applications");
    assert!(
        list.body.contains("/oauth/authorized_applications/1"),
        "{}",
        list.body
    );
    browser.post("/oauth/authorized_applications/1", &[("_method", "delete")]);
    assert_eq!(accounts_with(&server, &next), 401);
}

#[test]
fn a_public_client_needs_pkce_and_its_own_address() {
    let server = start("oauth-refused", "");
    let mut browser = server.signed_in("admin@one.test");
    for (name, value) in [
        ("client_id", "nobody"),
        ("redirect_uri", "https://evil.test/"),
        ("response_type", "token"),
        ("scope", "everything"),
        ("code_challenge", ""),
    ] {
        let mut fields = asked(CHALLENGE);
        for field in &mut fields {
            if field.0 == name {
                value.clone_into(&mut field.1);
            }
        }
        let page = browser.get(&address(&fields));
        assert_eq!(page.status, 400, "{name}: {}", page.body);
        let form: Vec<_> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
        assert_eq!(
            browser.post("/oauth/authorize", &form).status,
            400,
            "{name}"
        );
    }
    // Another site cannot say yes for the person.
    let form = address(&asked(CHALLENGE));
    let form = form.split_once('?').unwrap().1;
    let page = browser.send(
        "POST",
        "/oauth/authorize",
        "Origin: http://evil.test\r\n",
        form,
    );
    assert_eq!(page.status, 403);
    assert_eq!(server.value("SELECT count(*) FROM oauth_access_grants"), 0);
    // And saying no leads back with that.
    let body = format!("{form}&_method=delete");
    let page = browser.send(
        "POST",
        "/oauth/authorize",
        "Origin: http://maybe.test\r\n",
        &body,
    );
    assert!(
        page.location
            .starts_with("maybe://oauth/callback?error=access_denied"),
        "{}",
        page.location
    );
}

#[test]
fn only_a_super_admin_registers_clients() {
    let server = start("oauth-apps", "");
    let mut admin = server.signed_in("admin@one.test");
    assert_eq!(admin.get("/oauth/applications").status, 403);
    server.execute("UPDATE users SET role = 'super_admin' WHERE email = 'admin@one.test'");
    assert_eq!(admin.get("/oauth/applications").status, 200);
    let form = [
        ("name", "Budget tool"),
        ("redirect_uri", "javascript:alert(1)"),
    ];
    assert_eq!(admin.post("/oauth/applications", &form).status, 422);
    let form = [
        ("name", "Budget tool"),
        ("redirect_uri", "https://tool.test/back"),
        ("confidential", "1"),
    ];
    let page = admin.post("/oauth/applications", &form);
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("Client secret"));
    assert_eq!(server.value("SELECT count(*) FROM oauth_applications"), 2);
    admin.post("/oauth/applications/2", &[("_method", "delete")]);
    assert_eq!(server.value("SELECT count(*) FROM oauth_applications"), 1);
}

#[test]
fn asking_for_tokens_too_often_is_stopped() {
    let server = start("oauth-often", "");
    let ask = || program(&server, "POST", "/oauth/token", "", &json!({})).status;
    let statuses: Vec<u16> = (0..11).map(|_| ask()).collect();
    assert_eq!(statuses[..10], [400; 10]);
    assert_eq!(statuses[10], 429);
}

const DEVICE: &str = r#"{ "device_id": "d1", "device_name": "Phone", "device_type": "ios",
                          "os_version": "18", "app_version": "1.0" }"#;

fn device() -> Value {
    serde_json::from_str(DEVICE).unwrap()
}

fn post(server: &Server, path: &str, body: &Value) -> (u16, Value) {
    let page = call(server, "POST", path, "", body);
    (page.status, json_of(&page))
}

#[test]
fn the_mobile_app_signs_up_signs_in_and_refreshes() {
    let server = start("api-auth", "");
    let user = json!({ "email": "New@Phone.test", "password": "Password1!", "first_name": "Nia" });
    let (status, body) = post(
        &server,
        "/auth/signup",
        &json!({ "user": { "password": "short" }, "device": device() }),
    );
    assert_eq!(status, 422);
    assert_eq!(body["errors"][0], "Password must be at least 8 characters");
    let (status, _) = post(&server, "/auth/signup", &json!({ "user": user }));
    assert_eq!(status, 400);
    let new = json!({ "user": user, "device": device() });
    let (status, made) = post(&server, "/auth/signup", &new);
    assert_eq!(status, 201, "{made}");
    assert_eq!(made["user"]["email"], "new@phone.test");
    assert_eq!(made["expires_in"], 2_592_000);
    assert_eq!(
        accounts_with(&server, made["access_token"].as_str().unwrap()),
        200
    );
    let (status, body) = post(&server, "/auth/signup", &new);
    assert_eq!(
        (status, &body["errors"]),
        (422, &json!(["Email has already been taken"]))
    );

    let login = |password: &str| json!({ "email": "new@phone.test", "password": password, "device": device() });
    let (status, body) = post(&server, "/auth/login", &login("wrong"));
    assert_eq!(
        (status, &body["error"]),
        (401, &json!("Invalid email or password"))
    );
    let (status, signed_in) = post(&server, "/auth/login", &login("Password1!"));
    assert_eq!(status, 200, "{signed_in}");
    // A new sign-in on a device ends the earlier one there.
    assert_eq!(
        accounts_with(&server, made["access_token"].as_str().unwrap()),
        401
    );
    assert_eq!(server.value("SELECT count(*) FROM mobile_devices"), 1);

    let refresh = json!({ "refresh_token": signed_in["refresh_token"], "device": device() });
    let (status, fresh) = post(&server, "/auth/refresh", &refresh);
    assert_eq!(status, 200, "{fresh}");
    assert_eq!(post(&server, "/auth/refresh", &refresh).0, 401);
    assert_eq!(post(&server, "/auth/refresh", &json!({})).0, 400);
    assert_eq!(
        accounts_with(&server, fresh["access_token"].as_str().unwrap()),
        200
    );

    server.execute("UPDATE users SET otp_required = 1, otp_secret = 'JBSWY3DPEHPK3PXP' WHERE email = 'new@phone.test'");
    let (status, body) = post(&server, "/auth/login", &login("Password1!"));
    assert_eq!((status, &body["mfa_required"]), (401, &json!(true)));
}

#[test]
fn signing_up_can_need_an_invite_code() {
    let server = start(
        "api-invite",
        "INSERT INTO settings (var, value, created_at, updated_at) VALUES ('require_invite_for_signup', '--- true\n', '', '');
         INSERT INTO invite_codes (token, created_at, updated_at) VALUES ('abcd1234', '', '');",
    );
    let user = json!({ "email": "n@phone.test", "password": "Password1!" });
    let mut new = json!({ "user": user, "device": device() });
    assert_eq!(
        post(&server, "/auth/signup", &new).1["error"],
        "Invite code is required"
    );
    new["invite_code"] = json!("nope");
    assert_eq!(post(&server, "/auth/signup", &new).0, 403);
    new["invite_code"] = json!("ABCD1234");
    assert_eq!(post(&server, "/auth/signup", &new).0, 201);
    assert_eq!(server.value("SELECT count(*) FROM invite_codes"), 0);
}
