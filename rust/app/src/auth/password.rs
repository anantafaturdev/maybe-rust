//! Passwords are stored as bcrypt hashes, in the same form as the Rails app writes them.

use bcrypt::Version;

use super::random;
use crate::error::{Error, Result};

const COST: u32 = 12;
/// bcrypt ignores everything after this, so longer passwords are refused.
const MAX_BYTES: usize = 72;
/// A hash that is compared when there is no such user, so that the answer takes equally long.
const NOBODY: &str = "$2a$12$W7AU0CrTgL3J.1uZJrM/R.ZFXNip1blzEkws1PYJSe9YVjPLld8n2";

/// Slow on purpose: about a quarter of a second.
pub fn hash(password: &str) -> Result<String> {
    let parts = bcrypt::hash_with_salt(password, COST, random()?)
        .map_err(|error| Error::Message(format!("cannot hash the password: {error}")))?;
    Ok(parts.format_for_version(Version::TwoA))
}

/// Slow on purpose, also without a hash.
pub fn verify(password: &str, hash: Option<&str>) -> bool {
    let matches = bcrypt::verify(password, hash.unwrap_or(NOBODY)).unwrap_or(false);
    matches && hash.is_some()
}

/// Problems that stop any new password from being saved.
pub fn unusable(password: &str) -> Option<&'static str> {
    if password.is_empty() {
        Some("Password can't be blank")
    } else if password.len() > MAX_BYTES {
        Some("Password is too long")
    } else {
        None
    }
}

/// What a password needs when signing up.
pub fn weaknesses(password: &str) -> Vec<&'static str> {
    let has = |test: fn(char) -> bool| password.chars().any(test);
    let mut problems = Vec::new();
    if password.chars().count() < 8 {
        problems.push("Password must be at least 8 characters");
    }
    if !has(|c| c.is_ascii_uppercase()) || !has(|c| c.is_ascii_lowercase()) {
        problems.push("Password must include both uppercase and lowercase letters");
    }
    if !has(|c| c.is_ascii_digit()) {
        problems.push("Password must include at least one number");
    }
    if !has(|c| "!@#$%^&*(),.?\":{}|<>".contains(c)) {
        problems.push("Password must include at least one special character");
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made by the Rails app: `BCrypt::Password.create(password, cost:)`.
    const FROM_RAILS: [(&str, &str); 2] = [
        (
            "Password1!",
            "$2a$04$CAWA3sPSW5Gmx1TjaqXnXezT3VB2fuYci9uqwIP8Wb0fKBC2IDzOK",
        ),
        (
            "Password1!",
            "$2a$12$W7AU0CrTgL3J.1uZJrM/R.ZFXNip1blzEkws1PYJSe9YVjPLld8n2",
        ),
    ];

    #[test]
    fn accepts_passwords_saved_by_rails() {
        for (password, hash) in FROM_RAILS {
            assert!(verify(password, Some(hash)));
            assert!(!verify("password1!", Some(hash)));
        }
        // Letters outside ASCII, and longer than bcrypt reads.
        let long = format!("pässwörd-{}", "x".repeat(80));
        let hash = "$2a$04$3/c728l88bAJtQP8aBnphu7Kn5.7ivj1Lf/ZXwgCTgyGVVSeL1M1C";
        assert!(verify(&long, Some(hash)));
        assert!(!verify("passwörd", Some(hash)));
    }

    #[test]
    fn writes_the_form_that_rails_reads() {
        let first = hash("Password1!").unwrap();
        assert!(first.starts_with("$2a$12$") && first.len() == 60, "{first}");
        assert!(verify("Password1!", Some(&first)));
        assert_ne!(first, hash("Password1!").unwrap(), "the salt is random");
    }

    #[test]
    fn nobody_and_broken_hashes_never_match() {
        assert!(!verify("Password1!", None));
        assert!(!verify("", Some("")));
        assert!(!verify("Password1!", Some("Password1!")));
    }

    #[test]
    fn rules() {
        assert!(weaknesses("Password1!").is_empty());
        assert_eq!(weaknesses("short").len(), 4);
        assert_eq!(
            weaknesses("Password1"),
            ["Password must include at least one special character"]
        );
        assert!(unusable(&"é".repeat(36)).is_none());
        assert!(unusable(&"é".repeat(37)).is_some());
        assert!(unusable("").is_some());
    }
}
