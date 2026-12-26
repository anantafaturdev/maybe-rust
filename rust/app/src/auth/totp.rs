//! Two-factor codes: six digits that change every 30 seconds (RFC 6238), and backup codes.

use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;

use super::{random, to_hex};
use crate::error::Result;

const ISSUER: &str = "Maybe%20Finance";
const STEP: u64 = 30;
/// A code is still accepted this many seconds after it changed.
const LATE: u64 = 15;
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// A new secret of 32 letters and digits (base32), which is 160 bits.
pub fn new_secret() -> Result<String> {
    Ok(random::<32>()?
        .iter()
        .filter_map(|byte| ALPHABET.get(usize::from(byte % 32)))
        .map(|byte| char::from(*byte))
        .collect())
}

pub fn new_backup_codes() -> Result<Vec<String>> {
    (0..8).map(|_| Ok(to_hex(&random::<4>()?))).collect()
}

pub fn verify(secret: &str, code: &str, now: u64) -> bool {
    let Some(key) = decode(secret).filter(|key| !key.is_empty()) else {
        return false;
    };
    let steps = now.saturating_sub(LATE) / STEP..=now / STEP;
    steps.fold(false, |found, step| {
        found | same(&code_at(&key, step), code)
    })
}

/// The code that an app shows at this time.
pub fn code(secret: &str, now: u64) -> Option<String> {
    decode(secret).map(|key| code_at(&key, now / STEP))
}

/// What the QR code contains.
pub fn address(secret: &str, email: &str) -> String {
    // Letters, digits and "-_.~" stay. The rest becomes %XX.
    let mut account = String::new();
    for byte in email.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            account.push(char::from(byte));
        } else {
            account.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("otpauth://totp/{ISSUER}:{account}?secret={secret}&issuer={ISSUER}")
}

fn code_at(key: &[u8], step: u64) -> String {
    // HMAC takes keys of any length.
    let Ok(mut mac) = Hmac::<Sha1>::new_from_slice(key) else {
        return String::new();
    };
    mac.update(&step.to_be_bytes());
    let hash = mac.finalize().into_bytes();
    // The last four bits say where in the hash the number is.
    let offset = usize::from(hash.last().copied().unwrap_or(0) & 15);
    let number = hash
        .iter()
        .skip(offset)
        .take(4)
        .fold(0u32, |number, byte| number << 8 | u32::from(*byte));
    format!("{:06}", (number & 0x7fff_ffff) % 1_000_000)
}

/// Takes the same time wherever the first difference is.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |all, (a, b)| all | (a ^ b))
            == 0
}

fn decode(base32: &str) -> Option<Vec<u8>> {
    let (mut bytes, mut buffer, mut bits) = (Vec::new(), 0u32, 0);
    for letter in base32.trim_end_matches('=').bytes() {
        let letter = letter.to_ascii_uppercase();
        let value = ALPHABET.iter().position(|known| *known == letter)?;
        buffer = buffer << 5 | value as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";

    /// Made by the library that the Rails app uses: `ROTP::TOTP.new(SECRET).at(time)`.
    #[test]
    fn same_codes_as_rails() {
        for (time, code) in [
            (59, "503347"),
            (1_111_111_109, "088309"),
            (1_800_000_000, "877905"),
        ] {
            assert!(verify(SECRET, code, time), "{time}");
        }
    }

    /// The examples of RFC 6238, shortened from eight digits to six.
    #[test]
    fn same_codes_as_the_standard() {
        let key = b"12345678901234567890";
        assert_eq!(code_at(key, 59 / STEP), "287082");
        assert_eq!(code_at(key, 20_000_000_000 / STEP), "353130");
        assert_eq!(decode("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ").unwrap(), key);
    }

    #[test]
    fn a_code_works_for_15_more_seconds() {
        // 1,800,000,000 is the first second of a code.
        assert!(!verify(SECRET, "877905", 1_799_999_999));
        assert!(verify(SECRET, "877905", 1_800_000_029));
        assert!(verify(SECRET, "877905", 1_800_000_044));
        assert!(!verify(SECRET, "877905", 1_800_000_045));
    }

    #[test]
    fn wrong_input_never_matches() {
        for code in ["", "87790", "8779055", "٨٧٧٩٠٥", "877906"] {
            assert!(!verify(SECRET, code, 1_800_000_000), "{code}");
        }
        assert!(!verify("", "000000", 0));
        assert!(!verify("not base32!", "000000", 0));
    }

    #[test]
    fn new_secrets_and_codes() {
        let secret = new_secret().unwrap();
        assert_eq!(decode(&secret).unwrap().len(), 20);
        assert_ne!(secret, new_secret().unwrap());
        let codes = new_backup_codes().unwrap();
        assert!(codes.len() == 8 && codes.iter().all(|code| code.len() == 8));
    }

    #[test]
    fn same_address_as_rails() {
        assert_eq!(
            address(SECRET, "a+b@example.com"),
            "otpauth://totp/Maybe%20Finance:a%2Bb%40example.com?secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP&issuer=Maybe%20Finance"
        );
    }
}
