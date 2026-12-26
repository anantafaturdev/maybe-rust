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
        Transport::builder_dangerous(&smtp.host).tls(Tls::Opportunistic(encryption))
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
