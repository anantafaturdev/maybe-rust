//! Encrypts what has to be read again later, such as the access tokens of banks, with AES-256-GCM.

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};

use super::{from_hex, random, to_hex};
use crate::error::Result;

const PREFIX: &str = "enc:v1:";

fn key(bytes: &[u8; 32]) -> Result<LessSafeKey> {
    let key = UnboundKey::new(&AES_256_GCM, bytes).map_err(|_| "the key cannot be used")?;
    Ok(LessSafeKey::new(key))
}

pub fn seal(secret: &[u8; 32], text: &str) -> Result<String> {
    let nonce = random::<NONCE_LEN>()?;
    let mut bytes = text.as_bytes().to_vec();
    key(secret)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::empty(),
            &mut bytes,
        )
        .map_err(|_| "something could not be encrypted")?;
    Ok(format!("{PREFIX}{}{}", to_hex(&nonce), to_hex(&bytes)))
}

/// Whether it was encrypted. What the import copied from the Rails app is not.
pub fn is_sealed(stored: &str) -> bool {
    stored.starts_with(PREFIX)
}

/// The text again. Text that was never encrypted is given back as it is.
pub fn open(secret: &[u8; 32], stored: &str) -> Result<String> {
    let Some(sealed) = stored.strip_prefix(PREFIX) else {
        return Ok(stored.to_owned());
    };
    let damaged = "an encrypted value cannot be read. Was the .secret file replaced?";
    let bytes = from_hex(sealed).ok_or(damaged)?;
    let (nonce, rest) = bytes.split_at_checked(NONCE_LEN).ok_or(damaged)?;
    let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| damaged)?;
    let mut rest = rest.to_vec();
    let text = key(secret)?
        .open_in_place(nonce, Aad::empty(), &mut rest)
        .map_err(|_| damaged)?;
    Ok(String::from_utf8(text.to_vec()).map_err(|_| damaged)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_key_reads_it() {
        let sealed = seal(&[1; 32], "access-token").unwrap();
        assert!(is_sealed(&sealed) && !sealed.contains("access-token"));
        assert_ne!(sealed, seal(&[1; 32], "access-token").unwrap());
        assert_eq!(open(&[1; 32], &sealed).unwrap(), "access-token");
        assert!(open(&[2; 32], &sealed).is_err());
        assert!(open(&[1; 32], "enc:v1:00").is_err());
        assert_eq!(open(&[1; 32], "plain").unwrap(), "plain");
    }
}
