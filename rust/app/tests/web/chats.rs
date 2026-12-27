//! The chat, against a fake AI service. The answers it sends are in the form of recorded ones.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use serde_json::{Value, json};

use super::ai::{Answer, fake_ai_server, fake_ai_server_with_key, settings, wait};
use super::{ACCOUNTS, Browser, PEOPLE, Server, TRANSACTIONS};

const RECORDED: &str = include_str!("../data/openai/chat_answer.sse");
const ON: &str = "UPDATE users SET ai_enabled = 1;";

fn start(name: &str, more: &str, address: String) -> Server {
    let sql = format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}{more}");
    Server::start_with(name, &sql, settings(address))
}

pub fn stream(delta: Value, reason: &str) -> Answer {
    let first = json!({ "id": "c", "choices": [{ "index": 0, "delta": delta }] });
    let last =
        json!({ "id": "c", "choices": [{ "index": 0, "delta": {}, "finish_reason": reason }] });
    let body = format!("data: {first}\n\ndata: {last}\n\ndata: [DONE]\n\n");
    (200, "text/event-stream", body)
}

fn recorded(_: &str, _: &Value) -> Answer {
    (200, "text/event-stream", RECORDED.to_owned())
}

fn ask(browser: &mut Browser, question: &str) -> String {
    let page = browser.post("/chats", &[("chat[content]", question)]);
    assert_eq!(page.status, 303, "{}", page.body);
    page.location
}

fn settled(server: &Server) {
    wait(|| (server.value("SELECT count(*) FROM app_jobs") == 0).then_some(()));
}

#[test]
fn nothing_is_sent_without_consent() {
    let (address, asked) = fake_ai_server(recorded);
    let server = start("chat-consent", "", address);
    let mut browser = server.signed_in("admin@one.test");
    assert!(browser.get("/").body.contains("Enable Maybe AI"));
    let page = browser.post("/chats", &[("chat[content]", "Hello")]);
    assert_eq!(page.status, 403);
    assert_eq!(server.value("SELECT count(*) FROM chats"), 0);
    assert!(asked.recv_timeout(Duration::from_millis(300)).is_err());

    let user = format!("/users/{}", super::ADMIN_ID);
    let enable = [
        ("_method", "patch"),
        ("user[ai_enabled]", "true"),
        ("user[redirect_to]", "home"),
    ];
    assert_eq!(browser.post(&user, &enable).location, "/");
    assert!(!browser.get("/").body.contains("Enable Maybe AI"));
    ask(&mut browser, "Hello");
    let (to, body) = asked.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(to, "/v1/chat/completions");
    assert_eq!(
        (&body["model"], &body["stream"]),
        (&json!("test-model"), &json!(true))
    );
}

#[test]
fn a_chat_is_kept_renamed_and_deleted_only_by_its_owner() {
    let (address, _asked) = fake_ai_server(recorded);
    let server = start("chat-owner", ON, address);
    let mut browser = server.signed_in("admin@one.test");
    let chat = ask(&mut browser, &"Why <b>? ".repeat(20));
    settled(&server);
    let page = browser.get(&chat).body;
    assert!(page.contains("Your net worth is $1,000."), "{page}");
    assert!(page.contains("Why &lt;b&gt;?") && !page.contains("Why <b>"));
    // The title is the start of the first question.
    assert_eq!(server.value("SELECT length(title) FROM chats"), 80);
    assert_eq!(
        server.value("SELECT count(*) FROM messages WHERE status = 'complete'"),
        2
    );
    assert!(
        browser
            .get("/chats")
            .body
            .contains("less than a minute ago")
    );

    // Somebody of the same household, and of another one.
    for email in ["member@one.test", "admin@two.test"] {
        let mut other = server.signed_in(email);
        assert_eq!(other.get(&chat).status, 404, "{email}");
        assert_eq!(other.get(&format!("{chat}/edit")).status, 404);
        for (to, form) in [
            (chat.clone(), ("_method", "delete")),
            (chat.clone(), ("_method", "patch")),
            (format!("{chat}/messages"), ("message[content]", "Mine?")),
            (format!("{chat}/retry"), ("x", "")),
        ] {
            assert_eq!(other.post(&to, &[form]).status, 404, "{email} {to}");
        }
        assert!(!other.get("/chats").body.contains("Why"));
    }

    browser.post(&chat, &[("_method", "patch"), ("chat[title]", "Money")]);
    assert_eq!(
        server.value("SELECT count(*) FROM chats WHERE title = 'Money'"),
        1
    );
    assert_eq!(
        browser.post(&chat, &[("_method", "delete")]).location,
        "/chats"
    );
    for table in ["chats", "messages", "tool_calls"] {
        assert_eq!(
            server.value(&format!("SELECT count(*) FROM {table}")),
            0,
            "{table}"
        );
    }
}

#[test]
fn a_model_that_keeps_looking_things_up_is_stopped() {
    let (address, asked) = fake_ai_server(|_, body| {
        if body.get("tools").is_none() {
            return stream(json!({ "content": "That is all." }), "stop");
        }
        // The same twice at once.
        let call = |index: u32| json!({ "index": index, "id": format!("call{index}"), "function": { "name": "get_accounts", "arguments": "{}" } });
        stream(json!({ "tool_calls": [call(0), call(1)] }), "tool_calls")
    });
    let server = start("chat-rounds", ON, address);
    let mut browser = server.signed_in("admin@one.test");
    ask(&mut browser, "Which accounts?");
    settled(&server);
    let bodies: Vec<Value> = std::iter::from_fn(|| {
        asked
            .recv_timeout(Duration::from_millis(300))
            .ok()
            .map(|(_, body)| body)
    })
    .collect();
    // The question, five rounds of looking things up, and a last one without functions.
    assert_eq!(bodies.len(), 7);
    assert!(bodies[..6].iter().all(|body| body.get("tools").is_some()));
    let last = bodies[6]["messages"].as_array().unwrap();
    let results: Vec<&Value> = last.iter().filter(|m| m["role"] == "tool").collect();
    assert_eq!(results.len(), 12, "every call has an answer");
    let answer: Value = serde_json::from_str(results[0]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        answer["accounts"].as_array().unwrap().len(),
        2,
        "only our own"
    );
    assert!(!results[0]["content"].as_str().unwrap().contains("Secret"));
    assert_eq!(server.value("SELECT count(*) FROM tool_calls"), 12);
    assert_eq!(server.value("SELECT count(*) FROM messages"), 2);
}

#[test]
fn the_last_twenty_messages_are_sent_along() {
    let (address, asked) = fake_ai_server(recorded);
    let server = start("chat-history", ON, address);
    let mut browser = server.signed_in("admin@one.test");
    let chat = ask(&mut browser, "Question 0");
    settled(&server);
    for number in 1..=12 {
        browser.post(
            &format!("{chat}/messages"),
            &[("message[content]", &format!("Question {number}"))],
        );
        settled(&server);
    }
    let body = std::iter::from_fn(|| asked.recv_timeout(Duration::from_millis(300)).ok())
        .last()
        .unwrap()
        .1;
    let messages = body["messages"].as_array().unwrap();
    // The instructions, ten questions with their answers, and the new question.
    assert_eq!(messages.len(), 22);
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[1]["content"], "Question 2");
    assert_eq!(messages[2]["content"], "Your net worth is $1,000.");
    assert_eq!(messages[21]["content"], "Question 12");
}

#[test]
fn a_failed_answer_can_be_asked_for_again() {
    let (address, asked) = fake_ai_server({
        let calls = std::sync::atomic::AtomicU32::new(0);
        move |path, body| {
            if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
                return recorded(path, body);
            }
            // It breaks off after some text.
            let text = "data: {\"choices\":[{\"delta\":{\"content\":\"Half\"}}]}\n\n";
            (200, "text/event-stream", text.to_owned())
        }
    });
    let server = start("chat-retry", ON, address);
    let mut browser = server.signed_in("admin@one.test");
    let chat = ask(&mut browser, "Will this work?");
    settled(&server);
    let page = browser.get(&chat).body;
    assert!(
        page.contains("Failed to generate response") && !page.contains("Half"),
        "{page}"
    );
    assert_eq!(server.value("SELECT count(*) FROM messages"), 1);

    assert_eq!(browser.post(&format!("{chat}/retry"), &[]).location, chat);
    settled(&server);
    let page = browser.get(&chat).body;
    assert!(page.contains("Your net worth is $1,000.") && !page.contains("Failed to"));
    // Once it is answered, nothing is asked again.
    browser.post(&format!("{chat}/retry"), &[]);
    settled(&server);
    assert_eq!(
        std::iter::from_fn(|| asked.recv_timeout(Duration::from_millis(300)).ok()).count(),
        2
    );
}

/// Sends the first half of an answer, and the rest a moment later.
fn slow_ai_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut connection = listener.accept().unwrap().0;
        let mut request = [0; 1024];
        let _ = connection.read(&mut request).unwrap();
        let halves = RECORDED.split_once("data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-4.1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"is");
        let first = halves.unwrap().0;
        write!(
            connection,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{first}"
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(700));
        write!(connection, "{}", &RECORDED[first.len()..]).unwrap();
        // The rest of the question is read, so that closing does not reset the connection.
        let mut rest = Vec::new();
        connection
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let _ = connection.read_to_end(&mut rest);
    });
    address
}

/// The next message of a WebSocket, as the server sends it: not masked, and in one piece.
fn frame(socket: &mut impl Read) -> String {
    let mut head = [0; 2];
    socket.read_exact(&mut head).unwrap();
    assert_eq!(head[0], 0x81, "a text");
    let length = match head[1] {
        126 => {
            let mut long = [0; 2];
            socket.read_exact(&mut long).unwrap();
            usize::from(u16::from_be_bytes(long))
        }
        short => usize::from(short),
    };
    let mut text = vec![0; length];
    socket.read_exact(&mut text).unwrap();
    String::from_utf8(text).unwrap()
}

#[test]
fn open_pages_see_the_answer_while_it_is_written() {
    let server = start("chat-live", ON, slow_ai_server());
    let mut browser = server.signed_in("admin@one.test");
    let cookies: Vec<_> = browser
        .cookies
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    let mut socket = TcpStream::connect(("127.0.0.1", browser.port)).unwrap();
    write!(
        socket,
        "GET /live HTTP/1.1\r\nHost: maybe.test\r\nOrigin: http://maybe.test\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nCookie: {}\r\n\r\n",
        cookies.join("; ")
    )
    .unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut socket = BufReader::new(socket);
    let mut line = String::new();
    while line != "\r\n" {
        line.clear();
        socket.read_line(&mut line).unwrap();
    }

    let chat = ask(&mut browser, "How much?");
    let id = chat.rsplit('/').next().unwrap();
    assert!(
        frame(&mut socket).contains("data-thinking"),
        "the indicator goes away"
    );
    let first = frame(&mut socket);
    assert!(
        first.contains("Your net worth") && !first.contains("$1,000"),
        "{first}"
    );
    assert!(first.contains(&format!("targets=\"#messages[data-chat='{id}']\"")));
    let whole =
        std::iter::from_fn(|| Some(frame(&mut socket))).find(|text| text.contains("$1,000"));
    assert!(whole.unwrap().contains("Your net worth is $1,000."));
}

/// Asks one question, and returns the models that were asked, and the page of the chat.
fn with_fallback(
    name: &str,
    answer: impl Fn(&str, &Value) -> Answer + Send + 'static,
) -> (Vec<String>, String) {
    let (address, asked) = fake_ai_server(answer);
    let mut env = settings(address);
    env.push(("OPENAI_FALLBACK_MODEL", "test-fallback".into()));
    let sql = format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}{ON}");
    let server = Server::start_with(name, &sql, env);
    let mut browser = server.signed_in("admin@one.test");
    let chat = ask(&mut browser, "How much?");
    settled(&server);
    let models = asked.try_iter();
    let models = models.map(|(_, body)| body["model"].as_str().unwrap().to_owned());
    (models.collect(), browser.get(&chat).body)
}

#[test]
fn the_fallback_model_answers_when_the_first_does_not() {
    type Fails = fn() -> Answer;
    let failures: [(&str, Fails); 5] = [
        ("busy", || (429, "application/json", "{}".into())),
        ("broken", || (503, "text/plain", "Sorry".into())),
        ("refusal", || {
            stream(json!({ "refusal": "I cannot do that" }), "stop")
        }),
        ("empty", || stream(json!({}), "stop")),
        ("cut", || (200, "text/event-stream", String::new())),
    ];
    for (name, failure) in failures {
        let (models, page) = with_fallback(&format!("chat-fallback-{name}"), move |path, body| {
            if body["model"] == "test-fallback" {
                recorded(path, body)
            } else {
                failure()
            }
        });
        assert_eq!(models, ["test-model", "test-fallback"], "{name}");
        assert!(page.contains("Your net worth is $1,000."), "{name}: {page}");
        assert!(!page.contains("I cannot do that"));
    }
    // Both fail, and a wrong key is not a reason to ask again.
    for (status, expected) in [(500, 2), (401, 1)] {
        let (models, page) = with_fallback(&format!("chat-fallback-{status}"), move |_, _| {
            (status, "application/json", "{}".into())
        });
        assert_eq!(models.len(), expected);
        assert!(page.contains("Failed to generate response"));
    }
}

#[test]
fn the_fallback_model_can_be_at_another_service() {
    let (address, asked) = fake_ai_server(|_, _| {
        let body = r#"{"error":{"message":"Too many requests"}}"#;
        (429, "application/json", body.to_owned())
    });
    let (fallback, fallback_asked) = fake_ai_server_with_key("fallback-key", recorded);
    let mut env = settings(address);
    env.extend([
        ("OPENAI_FALLBACK_MODEL", "test-fallback".into()),
        ("OPENAI_FALLBACK_BASE_URL", fallback),
        ("OPENAI_FALLBACK_ACCESS_TOKEN", "fallback-key".into()),
    ]);
    let sql = format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}{ON}");
    let server = Server::start_with("chat-fallback-service", &sql, env);
    let mut browser = server.signed_in("admin@one.test");
    let chat = ask(&mut browser, "How much?");
    settled(&server);
    let page = browser.get(&chat).body;
    assert!(page.contains("Your net worth is $1,000."), "{page}");
    let primary: Vec<Value> = asked
        .try_iter()
        .map(|(_, body)| body["model"].clone())
        .collect();
    assert_eq!(primary, [json!("test-model")]);
    let fallback: Vec<Value> = fallback_asked
        .try_iter()
        .map(|(_, body)| body["model"].clone())
        .collect();
    assert_eq!(fallback, [json!("test-fallback")]);
}

#[test]
fn nothing_is_shown_or_looked_up_twice() {
    // It breaks off after some text.
    let (models, page) = with_fallback("chat-no-fallback-text", |_, _| {
        let text = "data: {\"choices\":[{\"delta\":{\"content\":\"Half\"}}]}\n\n";
        (200, "text/event-stream", text.to_owned())
    });
    assert_eq!(models, ["test-model"]);
    assert!(page.contains("Failed to generate response"));

    // It fails after something was looked up.
    let look = || {
        let call = json!({ "index": 0, "id": "c", "function": { "name": "get_accounts", "arguments": "{}" } });
        stream(json!({ "tool_calls": [call] }), "tool_calls")
    };
    let is_second = |body: &Value| body["messages"].to_string().contains("tool_call_id");
    let (models, _) = with_fallback("chat-no-fallback-lookup", move |_, body| {
        if is_second(body) {
            (500, "application/json", "{}".into())
        } else {
            look()
        }
    });
    assert_eq!(models, ["test-model", "test-model"]);

    // The fallback model goes on with what it looked up.
    let (models, page) = with_fallback("chat-fallback-stays", move |path, body| {
        if body["model"] == "test-model" {
            (500, "application/json", "{}".into())
        } else if is_second(body) {
            recorded(path, body)
        } else {
            look()
        }
    });
    assert_eq!(models, ["test-model", "test-fallback", "test-fallback"]);
    assert!(page.contains("Your net worth is $1,000."));
}
