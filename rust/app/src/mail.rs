//! Sends email over SMTP.

use std::time::Duration;

use askama::Template;
use lettre::message::{Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use tokio::runtime::Handle;

use crate::config::{Config, Smtp};
use crate::error::{Error, Result};

const TIMEOUT: Duration = Duration::from_secs(20);

pub struct Mailer {
    smtp: Option<Smtp>,
    sender: Mailbox,
    runtime: Handle,
}

#[derive(Template)]
#[template(path = "mail/password_reset.html")]
struct PasswordReset<'a> {
    link: &'a str,
}

#[derive(Template)]
#[template(path = "mail/email_confirmation.html")]
struct EmailConfirmation<'a> {
    link: &'a str,
}

#[derive(Template)]
#[template(path = "mail/email_confirmation.txt")]
struct EmailConfirmationText<'a> {
    link: &'a str,
}

#[derive(Template)]
#[template(path = "mail/invitation.html")]
struct Invitation<'a> {
    inviter: &'a str,
    family: &'a str,
    link: &'a str,
}

#[derive(Template)]
#[template(path = "mail/invitation.txt")]
struct InvitationText<'a> {
    inviter: &'a str,
    family: &'a str,
    link: &'a str,
}

/// Something that has to be paid, such as "Rent", "about $500.00" and "tomorrow".
pub struct BillLine {
    pub name: String,
    pub amount: String,
    pub when: String,
}

#[derive(Template)]
#[template(path = "mail/bills.html")]
struct Bills<'a> {
    title: &'a str,
    lines: &'a [BillLine],
    link: &'a str,
}

#[derive(Template)]
#[template(path = "mail/bills.txt")]
struct BillsText<'a> {
    title: &'a str,
    lines: &'a [BillLine],
    link: &'a str,
}

impl Mailer {
    pub fn new(config: &Config, runtime: Handle) -> Result<Self> {
        let address = config
            .sender
            .parse()
            .map_err(|_| Error::from("EMAIL_SENDER is not an email address"))?;
        Ok(Self {
            smtp: config.smtp.clone(),
            sender: Mailbox::new(Some("Maybe Finance".into()), address),
            runtime,
        })
    }

    pub fn password_reset(&self, to: &str, link: &str) -> Result<()> {
        let html = SinglePart::html(PasswordReset { link }.render()?);
        let message = self
            .message(to, "Maybe: Reset your password")?
            .singlepart(html);
        self.send(message.map_err(unsendable)?);
        Ok(())
    }

    pub fn email_confirmation(&self, to: &str, link: &str) -> Result<()> {
        let parts = MultiPart::alternative_plain_html(
            EmailConfirmationText { link }.render()?,
            EmailConfirmation { link }.render()?,
        );
        let message = self
            .message(to, "Maybe: Confirm your email change")?
            .multipart(parts);
        self.send(message.map_err(unsendable)?);
        Ok(())
    }

    pub fn invitation(&self, to: &str, inviter: &str, family: &str, link: &str) -> Result<()> {
        let text = InvitationText {
            inviter,
            family,
            link,
        };
        let html = Invitation {
            inviter,
            family,
            link,
        };
        let parts = MultiPart::alternative_plain_html(text.render()?, html.render()?);
        let subject = format!("{inviter} has invited you to join their household on Maybe!");
        let message = self.message(to, &subject)?.multipart(parts);
        self.send(message.map_err(unsendable)?);
        Ok(())
    }

    pub fn bills(&self, to: &str, lines: &[BillLine], link: &str) -> Result<()> {
        let title = match lines {
            [line] => format!("{} is due {}", line.name, line.when),
            _ => format!("{} bills are due", lines.len()),
        };
        let title = title.as_str();
        let text = BillsText { title, lines, link }.render()?;
        let html = Bills { title, lines, link }.render()?;
        let parts = MultiPart::alternative_plain_html(text, html);
        let message = self
            .message(to, &format!("Maybe: {title}"))?
            .multipart(parts);
        self.send(message.map_err(unsendable)?);
        Ok(())
    }

    fn message(&self, to: &str, subject: &str) -> Result<lettre::message::MessageBuilder> {
        let to = to
            .parse()
            .map_err(|_| Error::from("cannot send to this email address"))?;
        Ok(Message::builder()
            .from(self.sender.clone())
            .to(Mailbox::new(None, to))
            .subject(subject))
    }

    /// Sends in the background, so that a page never waits for the mail server, and its loading time does not
    /// tell whether an email was sent.
    fn send(&self, message: Message) {
        let Some(smtp) = self.smtp.clone() else {
            eprintln!("email not sent: SMTP_ADDRESS is not set");
            return;
        };
        self.runtime.spawn(async move {
            match deliver(&smtp, message).await {
                Ok(()) => println!("email sent"),
                Err(error) => eprintln!("email not sent: {error}"),
            }
        });
    }
}

/// Connects for each message. A connection that stays open would only cost memory.
async fn deliver(smtp: &Smtp, message: Message) -> Result<(), lettre::transport::smtp::Error> {
    type Transport = AsyncSmtpTransport<Tokio1Executor>;
    let mut transport = if smtp.tls {
        Transport::relay(&smtp.host)?
    } else {
        use lettre::transport::smtp::client::{Tls, TlsParameters};
        let encryption = TlsParameters::new(smtp.host.clone())?;
        // Somebody on the way can pretend that the server has no encryption. An email may then go out readable, as is
        // usual between mail servers, but the password may not.
        let encryption = match smtp.login {
            Some(_) => Tls::Required(encryption),
            None => Tls::Opportunistic(encryption),
        };
        Transport::builder_dangerous(&smtp.host).tls(encryption)
    };
    if let Some((user, password)) = &smtp.login {
        transport = transport.credentials(Credentials::new(user.clone(), password.clone()));
    }
    let transport = transport.port(smtp.port).timeout(Some(TIMEOUT)).build();
    transport.send(message).await.map(|_| ())
}

fn unsendable(error: lettre::error::Error) -> Error {
    Error::Message(format!("cannot write the email: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::channel;

    /// Sends an email to a server that knows passwords but has no encryption, and returns what the server was told.
    fn told(login: Option<(String, String)>) -> (bool, Vec<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sender, lines) = channel();
        let server = std::thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let read = BufReader::new(connection.try_clone().unwrap()).lines();
            connection.write_all(b"220 fake\r\n").unwrap();
            let mut is_text = false;
            for line in read.map_while(Result::ok) {
                let answer = match line.as_str() {
                    "." => "250 ok",
                    _ if is_text => continue,
                    "DATA" => "354 go on",
                    "QUIT" => "221 bye",
                    text if text.starts_with("EHLO") => "250-fake\r\n250 AUTH PLAIN LOGIN",
                    text if text.starts_with("AUTH") => "235 welcome",
                    _ => "250 ok",
                };
                is_text = line == "DATA";
                let _ = sender.send(line);
                let _ = write!(connection, "{answer}\r\n");
            }
        });
        let smtp = Smtp {
            host: "127.0.0.1".into(),
            port,
            login,
            tls: false,
        };
        let message = Message::builder()
            .from("a@example.com".parse().unwrap())
            .to("b@example.com".parse().unwrap())
            .body("text".to_owned())
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let sent = runtime.block_on(deliver(&smtp, message)).is_ok();
        drop(runtime);
        server.join().unwrap();
        (sent, lines.into_iter().collect())
    }

    #[test]
    fn a_password_is_never_sent_without_encryption() {
        let (sent, lines) = told(None);
        assert!(sent && lines.contains(&"DATA".to_owned()), "{lines:?}");
        let (sent, lines) = told(Some(("user".into(), "password".into())));
        assert!(!sent);
        assert!(
            lines
                .iter()
                .all(|line| line.starts_with("EHLO") || line == "QUIT"),
            "{lines:?}"
        );
    }
}
