//! Text that the browser or an email carries for us, signed so that nobody can change or invent it.
//! It can be read by whoever has it, so it never contains secrets.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use super::{from_hex, random, to_hex};
use crate::clock;
use crate::error::{Error, Result};

/// What a token is for. A token made for one purpose is worthless for another.
#[derive(Clone, Copy)]
pub enum Purpose {
    Session,
    /// The password was right, the two-factor code is still missing.
    TwoFactor,
    /// A message for the next page.
    Flash,
    PasswordReset,
    EmailConfirmation,
}

/// The key that signs. Whoever has it can sign in as anybody.
pub struct Secret([u8; 32]);

impl Secret {
    /// Reads the key from a file that only the owner can read, and creates it on the first start.
    pub fn load(file: &Path) -> Result<Self> {
        let at = |error: std::io::Error| Error::from(error).at(file.display());
        let text = match fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let text = to_hex(&random::<32>()?);
                let mut new = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(file)
                    .map_err(at)?;
                new.write_all(text.as_bytes()).map_err(at)?;
                new.sync_all().map_err(at)?;
                text
            }
            Err(error) => return Err(at(error)),
        };
        from_hex(text.trim())
            .and_then(|key| key.try_into().ok())
            .map(Self)
            .ok_or_else(|| {
                let place = file.display();
                Error::Message(format!(
                    "{place} is damaged. Delete it to get a new one. Everybody then has to sign in again"
                ))
            })
    }

    pub fn sign(&self, purpose: Purpose, value: &str, valid_for: Option<Duration>) -> String {
        let expires = valid_for.map_or(0, |time| clock::unix(clock::now() + time));
        let content = format!("{expires} {value}");
        let signature = self.mac(purpose, &content).finalize().into_bytes();
        format!("{}-{}", to_hex(content.as_bytes()), to_hex(&signature))
    }

    /// The value, if we signed it for this purpose and it has not expired.
    pub fn verify(&self, purpose: Purpose, token: &str) -> Option<String> {
        let (content, signature) = token.split_once('-')?;
        let content = String::from_utf8(from_hex(content)?).ok()?;
        self.mac(purpose, &content)
            .verify_slice(&from_hex(signature)?)
            .ok()?;
        let (expires, value) = content.split_once(' ')?;
        let expires: u64 = expires.parse().ok()?;
        (expires == 0 || clock::unix(clock::now()) < expires).then(|| value.to_owned())
    }

    /// A key of its own for something else than signing.
    pub fn derive(&self, label: &str) -> [u8; 32] {
        let mut mac = self.hmac();
        mac.update(b"derive\0");
        mac.update(label.as_bytes());
        mac.finalize().into_bytes().into()
    }

    /// A short summary of something secret. Put in a token, it makes the token stop working when that changes.
    pub fn fingerprint(&self, secret: &str) -> String {
        let mut mac = self.hmac();
        mac.update(b"fingerprint\0");
        mac.update(secret.as_bytes());
        let mut text = to_hex(&mac.finalize().into_bytes());
        text.truncate(32);
        text
    }

    fn mac(&self, purpose: Purpose, content: &str) -> Hmac<Sha256> {
        let purpose: &[u8] = match purpose {
            Purpose::Session => b"session\0",
            Purpose::TwoFactor => b"two-factor\0",
            Purpose::Flash => b"flash\0",
            Purpose::PasswordReset => b"password reset\0",
            Purpose::EmailConfirmation => b"email confirmation\0",
        };
        let mut mac = self.hmac();
        mac.update(purpose);
        mac.update(content.as_bytes());
        mac
    }

    fn hmac(&self) -> Hmac<Sha256> {
        Hmac::new(&self.key_block().into())
    }

    /// HMAC-SHA-256 fills short keys up with zeros to 64 bytes.
    fn key_block(&self) -> [u8; 64] {
        let mut block = [0; 64];
        for (to, from) in block.iter_mut().zip(self.0) {
            *to = from;
        }
        block
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: Secret = Secret([7; 32]);

    #[test]
    fn standard_hmac() {
        // RFC 4231, test case 1, with the key filled up to 32 bytes with zeros, which does not change the result.
        let mut key = [0; 32];
        key[..20].fill(0x0b);
        let mut mac = Secret(key).hmac();
        mac.update(b"Hi There");
        assert_eq!(
            to_hex(&mac.finalize().into_bytes()),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn reads_back_what_it_signed() {
        let token = SECRET.sign(Purpose::Session, "an id", None);
        assert_eq!(SECRET.verify(Purpose::Session, &token).unwrap(), "an id");
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'));
    }

    #[test]
    fn every_change_is_noticed() {
        let token = SECRET.sign(Purpose::Session, "an id", None);
        for position in 0..token.len() {
            for letter in ["0", "1", "-", "f"] {
                let mut changed = token.clone();
                changed.replace_range(position..=position, letter);
                if changed != token {
                    assert_eq!(SECRET.verify(Purpose::Session, &changed), None, "{changed}");
                }
            }
            assert_eq!(SECRET.verify(Purpose::Session, &token[..position]), None);
        }
        // Another value with the signature of this one, and a value without a signature.
        let (_, signature) = token.split_once('-').unwrap();
        let other = to_hex(b"0 other id");
        for forged in [format!("{other}-{signature}"), format!("{other}-"), other] {
            assert_eq!(SECRET.verify(Purpose::Session, &forged), None);
        }
    }

    #[test]
    fn only_for_its_own_purpose_and_key() {
        let token = SECRET.sign(Purpose::TwoFactor, "an id", None);
        assert_eq!(SECRET.verify(Purpose::Session, &token), None);
        assert_eq!(Secret([8; 32]).verify(Purpose::TwoFactor, &token), None);
    }

    #[test]
    fn expires() {
        let sign = |time| SECRET.sign(Purpose::PasswordReset, "an id", Some(time));
        let verify = |token: String| SECRET.verify(Purpose::PasswordReset, &token);
        assert!(verify(sign(Duration::from_secs(60))).is_some());
        assert!(verify(sign(Duration::ZERO)).is_none());
    }

    #[test]
    fn the_key_file_is_private_and_kept() {
        let file = std::env::temp_dir().join(format!("app-secret-{}", std::process::id()));
        let _ = fs::remove_file(&file);
        let first = Secret::load(&file).unwrap();
        let second = Secret::load(&file).unwrap();
        let mode = std::os::unix::fs::MetadataExt::mode(&fs::metadata(&file).unwrap());
        fs::write(&file, "").unwrap();
        let damaged = Secret::load(&file).is_err();
        fs::remove_file(&file).unwrap();
        assert_eq!(first.0, second.0);
        assert_eq!(mode & 0o777, 0o600);
        assert!(damaged);
    }
}
