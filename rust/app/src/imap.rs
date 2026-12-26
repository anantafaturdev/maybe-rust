//! Just enough of IMAP to read emails: sign in, open the inbox without changing it, search and fetch.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

use crate::error::{Error, Result};

const TIMEOUT: Duration = Duration::from_secs(30);
/// Larger emails are not about a payment. Gmail takes up to 25 MB.
const LARGEST: usize = 5 * 1024 * 1024;
const LONGEST_LINE: u64 = 1024 * 1024;

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

pub struct Mailbox {
    stream: BufReader<Box<dyn Stream>>,
    commands: u32,
}

/// What a command was answered with: the lines, and the texts that came along with them.
struct Answer {
    lines: Vec<String>,
    literal: Option<Vec<u8>>,
}

impl Mailbox {
    /// Without `tls` the password goes over the network as it is, so that is only allowed on this machine.
    pub fn open(host: &str, port: u16, tls: bool) -> Result<Self> {
        let address = (host, port)
            .to_socket_addrs()?
            .next()
            .ok_or("the mail server has no address")?;
        if !tls && !address.ip().is_loopback() {
            return Err("the mail server is only used without encryption on this machine".into());
        }
        let connection = TcpStream::connect_timeout(&address, TIMEOUT)?;
        connection.set_read_timeout(Some(TIMEOUT))?;
        connection.set_write_timeout(Some(TIMEOUT))?;
        let stream: Box<dyn Stream> = if tls {
            Box::new(encrypted(host, connection)?)
        } else {
            Box::new(connection)
        };
        let mut mailbox = Self {
            stream: BufReader::new(stream),
            commands: 0,
        };
        if !mailbox.line()?.starts_with("* OK") {
            return Err("the mail server does not answer".into());
        }
        Ok(mailbox)
    }

    pub fn sign_in(&mut self, user: &str, password: &str) -> Result<()> {
        let command = format!("LOGIN {} {}", quoted(user)?, quoted(password)?);
        self.command(&command)
            .map(|_| ())
            .map_err(|_| Error::from("the mail server refused the address and password"))
    }

    /// Opens the inbox for reading only, so that no email is marked as read.
    pub fn open_inbox(&mut self) -> Result<()> {
        self.command("EXAMINE INBOX").map(|_| ())
    }

    /// The numbers of the emails that fit, such as `SINCE 1-Dec-2026 FROM "bank.example"`.
    pub fn search(&mut self, criteria: &str) -> Result<Vec<u32>> {
        let answer = self.command(&format!("UID SEARCH {criteria}"))?;
        let numbers = answer
            .lines
            .iter()
            .filter_map(|line| line.strip_prefix("* SEARCH"));
        Ok(numbers
            .flat_map(str::split_whitespace)
            .filter_map(|number| number.parse().ok())
            .collect())
    }

    /// The whole email, or nothing if it is too large or gone. It is not marked as read.
    pub fn fetch(&mut self, number: u32) -> Result<Option<Vec<u8>>> {
        Ok(self
            .command(&format!("UID FETCH {number} BODY.PEEK[]"))?
            .literal)
    }

    pub fn sign_out(mut self) {
        let _ = self.command("LOGOUT");
    }

    fn command(&mut self, command: &str) -> Result<Answer> {
        self.commands += 1;
        let tag = format!("a{}", self.commands);
        let stream = self.stream.get_mut();
        stream.write_all(format!("{tag} {command}\r\n").as_bytes())?;
        stream.flush()?;
        let mut answer = Answer {
            lines: Vec::new(),
            literal: None,
        };
        loop {
            let line = self.line()?;
            if let Some(rest) = line
                .strip_prefix(&tag)
                .and_then(|rest| rest.strip_prefix(' '))
            {
                if rest.starts_with("OK") {
                    return Ok(answer);
                }
                return Err("the mail server refused a command".into());
            }
            // `{1234}` at the end means that this many bytes follow.
            let length = line
                .strip_suffix('}')
                .and_then(|line| line.rsplit_once('{'))
                .and_then(|(_, length)| length.parse::<usize>().ok());
            answer.lines.push(line);
            if let Some(length) = length {
                let mut text = (&mut self.stream).take(length as u64);
                if length <= LARGEST {
                    let mut bytes = Vec::with_capacity(length);
                    text.read_to_end(&mut bytes)?;
                    answer.literal = Some(bytes);
                } else {
                    std::io::copy(&mut text, &mut std::io::sink())?;
                }
            }
        }
    }

    fn line(&mut self) -> Result<String> {
        let mut bytes = Vec::new();
        (&mut self.stream)
            .take(LONGEST_LINE)
            .read_until(b'\n', &mut bytes)?;
        if bytes.last() != Some(&b'\n') {
            return Err("the mail server closed the connection".into());
        }
        Ok(String::from_utf8_lossy(&bytes).trim_end().to_owned())
    }
}

fn quoted(text: &str) -> Result<String> {
    if text.chars().any(char::is_control) {
        return Err("a line break cannot be sent to the mail server".into());
    }
    Ok(format!(
        "\"{}\"",
        text.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

// rustls marks `ring` as old because it has no post-quantum key exchange. It is kept because
// the rest of the app already builds it, and it is much smaller than the other one.
#[allow(deprecated)]
fn encrypted(
    host: &str,
    connection: TcpStream,
) -> Result<StreamOwned<ClientConnection, TcpStream>> {
    let unusable = |error: rustls::Error| Error::Message(format!("no encryption: {error}"));
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let config =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(unusable)?
            .with_root_certificates(roots)
            .with_no_client_auth();
    let name = ServerName::try_from(host.to_owned())
        .map_err(|_| Error::from("the name of the mail server is not valid"))?;
    let client = ClientConnection::new(Arc::new(config), name).map_err(unusable)?;
    Ok(StreamOwned::new(client, connection))
}
