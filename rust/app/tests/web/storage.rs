//! Uploaded files in a bucket, against a fake one that keeps them in memory.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{ACCOUNTS, PEOPLE, Server};

type Objects = Arc<Mutex<HashMap<String, Vec<u8>>>>;

fn fake_bucket() -> (u16, Objects) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let objects = Objects::default();
    let kept = objects.clone();
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let mut reader = BufReader::new(connection.try_clone().unwrap());
            let mut head = Vec::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                head.push(line.trim().to_owned());
            }
            let header = |name: &str| {
                head.iter().find_map(|line| {
                    let (start, value) = line.split_once(':')?;
                    start.eq_ignore_ascii_case(name).then(|| value.trim())
                })
            };
            let mut request = head[0].split(' ');
            let (method, path) = (request.next().unwrap(), request.next().unwrap());
            let signed = header("authorization").is_some_and(|value| {
                value.starts_with("AWS4-HMAC-SHA256 Credential=access/")
                    && value.contains("/eu-test-1/s3/aws4_request,")
            });
            let mut body = vec![0; header("content-length").map_or(0, |n| n.parse().unwrap())];
            reader.read_exact(&mut body).unwrap();
            let mut objects = kept.lock().unwrap();
            let (status, answer) = match method {
                _ if !signed => ("403 Forbidden", Vec::new()),
                "PUT" => {
                    objects.insert(path.to_owned(), body);
                    ("200 OK", Vec::new())
                }
                "GET" => match objects.get(path) {
                    Some(object) => ("200 OK", object.clone()),
                    None => ("404 Not Found", Vec::new()),
                },
                _ => {
                    objects.remove(path);
                    ("204 No Content", Vec::new())
                }
            };
            write!(
                connection,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                answer.len()
            )
            .unwrap();
            connection.write_all(&answer).unwrap();
        }
    });
    (port, objects)
}

#[test]
fn an_export_goes_into_the_bucket_and_comes_back() {
    let (port, objects) = fake_bucket();
    let env = vec![
        ("ACTIVE_STORAGE_SERVICE", "amazon".to_owned()),
        ("S3_ENDPOINT", format!("http://127.0.0.1:{port}")),
        ("S3_REGION", "eu-test-1".to_owned()),
        ("S3_BUCKET", "files".to_owned()),
        ("S3_ACCESS_KEY_ID", "access".to_owned()),
        ("S3_SECRET_ACCESS_KEY", "secret".to_owned()),
    ];
    let server = Server::start_with("bucket", &format!("{PEOPLE}{ACCOUNTS}"), env);
    let mut admin = server.signed_in("admin@one.test");
    admin.post("/family_exports", &[]);
    for _ in 0..100 {
        if server.value("SELECT count(*) FROM family_exports WHERE status = 'completed'") == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let names: Vec<String> = objects.lock().unwrap().keys().cloned().collect();
    assert_eq!(names.len(), 1);
    assert!(names[0].starts_with("/files/"), "{names:?}");
    let in_amazon = "SELECT count(*) FROM active_storage_blobs WHERE service_name = 'amazon'";
    assert_eq!(server.value(in_amazon), 1);

    let page = admin.get("/settings/profile").body;
    let link = page
        .split("href=\"/family_exports/")
        .find(|part| part.contains("/download\""));
    let id = link.unwrap().split('/').next().unwrap();
    let head = admin.head_of(&format!("/family_exports/{id}/download"));
    assert!(head.contains("content-type: application/zip"), "{head}");

    // More than is read at once.
    let large = vec![7; 1_000_000];
    objects
        .lock()
        .unwrap()
        .insert(names[0].clone(), large.clone());
    let answer = admin.bytes_of(&format!("/family_exports/{id}/download"));
    let head = String::from_utf8_lossy(&answer[..answer.len().min(1000)]).to_lowercase();
    assert!(head.contains("content-length: 1000000"), "{head}");
    assert!(answer.ends_with(&large));
}

#[test]
fn only_the_last_exports_are_kept() {
    let env = vec![(
        "STORAGE_DIR",
        format!("{}/kept-exports", env!("CARGO_TARGET_TMPDIR")),
    )];
    let server = Server::start_with("exports", &format!("{PEOPLE}{ACCOUNTS}"), env);
    let mut admin = server.signed_in("admin@one.test");
    let mut other = server.signed_in("admin@two.test");
    other.post("/family_exports", &[]);
    for _ in 0..7 {
        admin.post("/family_exports", &[]);
    }
    let waiting = "SELECT count(*) FROM family_exports WHERE status IN ('pending', 'processing')";
    for _ in 0..200 {
        if server.value(waiting) == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let of = |family: u32| {
        server.value(&format!(
            "SELECT count(*) FROM family_exports WHERE status = 'completed' AND family_id = unhex(printf('%032x', {family}))"
        ))
    };
    assert_eq!((of(1), of(2)), (5, 1));
    assert_eq!(server.value("SELECT count(*) FROM active_storage_blobs"), 6);
}
