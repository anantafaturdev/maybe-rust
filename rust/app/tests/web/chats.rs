//! The chat, against a fake AI service. The answers it sends are in the form of recorded ones.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use serde_json::{Value, json};

use super::ai::{Answer, fake_ai_server, settings, wait};
use super::{ACCOUNTS, Browser, PEOPLE, Server, TRANSACTIONS};

const RECORDED: &str = include_str!("../data/openai/chat_answer.sse");
const ON: &str = "UPDATE users SET ai_enabled = 1;";

fn start(name: &str, more: &str, address: String) -> Server {
    let sql = format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}{more}");
    Server::start_with(name, &sql, settings(address))
}

fn stream(delta: Value, reason: &str) -> Answer {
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

#[test]
fn a_program_chats_through_the_api() {
    let (address, _asked) = fake_ai_server(recorded);
    let keys = super::api::keys();
    let server = start("chat-api", &keys, address);
    let call = |method: &str, path: &str, key: &str, body: Value| {
        super::api::call(&server, method, path, key, &body)
    };
    let new = json!({ "title": "From a program", "message": "Hello" });
    let page = call("POST", "/chats", "write-key", new.clone());
    assert_eq!(page.status, 403);
    assert_eq!(super::api::json_of(&page)["error"], "feature_disabled");
    server.execute(ON);
    assert_eq!(call("POST", "/chats", "read-key", new.clone()).status, 403);
    let page = call("POST", "/chats", "write-key", new);
    assert_eq!(page.status, 201, "{}", page.body);
    let chat = super::api::json_of(&page);
    let path = format!("/chats/{}", chat["id"].as_str().unwrap());
    settled(&server);

    let shown = super::api::json_of(&call("GET", &path, "write-key", Value::Null));
    assert_eq!(shown["messages"][0]["content"], "Hello");
    assert_eq!(shown["messages"][1]["role"], "assistant");
    assert_eq!(shown["pagination"]["total_count"], 2);
    let list = super::api::json_of(&call("GET", "/chats", "write-key", Value::Null));
    assert_eq!(list["chats"][0]["message_count"], 2);
    // Only its owner sees it.
    assert_eq!(call("GET", &path, "other-key", Value::Null).status, 404);
    assert_eq!(call("DELETE", &path, "other-key", Value::Null).status, 404);

    let messages = format!("{path}/messages");
    let page = call("POST", &messages, "write-key", json!({ "content": " " }));
    assert_eq!(page.status, 422);
    let page = call(
        "POST",
        &messages,
        "write-key",
        json!({ "content": "More?" }),
    );
    assert_eq!(page.status, 201, "{}", page.body);
    assert_eq!(super::api::json_of(&page)["ai_response_status"], "pending");
    settled(&server);
    let retry = format!("{messages}/retry");
    let page = call("POST", &retry, "write-key", Value::Null);
    assert_eq!(page.status, 202, "{}", page.body);
    let answer = super::api::json_of(&page)["message_id"].clone();
    settled(&server);
    let shown = super::api::json_of(&call("GET", &path, "write-key", Value::Null));
    assert_eq!(shown["messages"].as_array().unwrap().len(), 5);
    assert_eq!(shown["messages"][4]["id"], answer);

    let renamed = call("PATCH", &path, "write-key", json!({ "title": "Renamed" }));
    assert_eq!(super::api::json_of(&renamed)["title"], "Renamed");
    assert_eq!(call("DELETE", &path, "write-key", Value::Null).status, 204);
    assert_eq!(server.value("SELECT count(*) FROM messages"), 0);
}
