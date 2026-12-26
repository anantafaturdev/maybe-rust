//! OAuth 2 with the tables of the Rails app: clients, codes and tokens. Like Rails, only hashes of secrets are
//! kept.

use rusqlite::{Connection, OptionalExtension, Row, params};
use sha2::{Digest, Sha256};

use super::now;
use crate::auth::{random, to_hex};
use crate::error::Result;
use crate::id::Id;

/// Every scope that there is. `read_write` includes reading.
pub const SCOPES: [&str; 2] = ["read", "read_write"];
/// How long a code can be exchanged, in seconds.
const CODE_LIFE: i64 = 600;

pub fn hashed(secret: &str) -> String {
    to_hex(&Sha256::digest(secret.as_bytes()))
}

/// A new secret that nobody can guess.
pub fn secret() -> Result<String> {
    Ok(to_hex(&random::<32>()?))
}

/// What `S256` makes of the verifier of a client: its hash in base64 for addresses.
pub fn challenge_of(verifier: &str) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let hash = Sha256::digest(verifier.as_bytes());
    let mut text = String::new();
    for chunk in hash.chunks(3) {
        let bits = chunk
            .iter()
            .chain([0, 0].iter())
            .take(3)
            .fold(0u32, |bits, byte| bits << 8 | u32::from(*byte));
        for place in 0..=chunk.len() {
            let letter = (bits >> (18 - 6 * place)) & 63;
            let letter = usize::try_from(letter).ok().and_then(|at| LETTERS.get(at));
            text.extend(letter.map(|letter| char::from(*letter)));
        }
    }
    text
}

/// A program that may ask people for access.
pub struct Client {
    pub id: i64,
    pub name: String,
    pub uid: String,
    secret: String,
    /// One in each line.
    pub redirect_uris: String,
    /// What it may ask for. Empty means every scope.
    pub scopes: String,
    /// Whether it can keep a secret. A program on a phone cannot, and proves itself with PKCE.
    pub confidential: bool,
}

const CLIENT: &str =
    "SELECT id, name, uid, secret, redirect_uri, scopes, confidential FROM oauth_applications";

fn client(row: &Row<'_>) -> rusqlite::Result<Client> {
    Ok(Client {
        id: row.get(0)?,
        name: row.get(1)?,
        uid: row.get(2)?,
        secret: row.get(3)?,
        redirect_uris: row.get(4)?,
        scopes: row.get(5)?,
        confidential: row.get(6)?,
    })
}

impl Client {
    pub fn find(db: &Connection, uid: &str) -> Result<Option<Self>> {
        let sql = format!("{CLIENT} WHERE uid = ?");
        Ok(db.query_row(&sql, [uid], client).optional()?)
    }

    pub fn all(db: &Connection) -> Result<Vec<Self>> {
        let mut statement = db.prepare(&format!("{CLIENT} ORDER BY id"))?;
        let rows = statement.query_map([], client)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn has_secret(&self, secret: &str) -> bool {
        self.secret == hashed(secret)
    }

    /// Only an address that was registered, letter for letter.
    pub fn leads_to(&self, address: &str) -> bool {
        self.redirect_uris
            .split_whitespace()
            .any(|known| known == address)
    }

    /// Whether it may ask for all of these scopes.
    pub fn may_ask(&self, scopes: &str) -> bool {
        let own: Vec<&str> = self.scopes.split_whitespace().collect();
        scopes.split_whitespace().next().is_some()
            && scopes
                .split_whitespace()
                .all(|scope| SCOPES.contains(&scope) && (own.is_empty() || own.contains(&scope)))
    }
}

/// Adds a client. Returns its id for the public, and its secret, which is not kept.
pub fn register(
    db: &Connection,
    name: &str,
    redirect_uris: &str,
    scopes: &str,
    confidential: bool,
    owner: Option<Id>,
) -> Result<(i64, String, String)> {
    let (uid, plain) = (secret()?, secret()?);
    let id = db.query_row(
        "INSERT INTO oauth_applications (name, uid, secret, redirect_uri, scopes, confidential, owner_id,
                                         owner_type, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, iif(?7 IS NULL, NULL, 'User'), ?8, ?8) RETURNING id",
        params![name, uid, hashed(&plain), redirect_uris, scopes, confidential, owner, now()],
        |row| row.get(0),
    )?;
    Ok((id, uid, plain))
}

/// Removes a client with its codes and tokens.
pub fn remove(db: &Connection, client: i64) -> Result<()> {
    for sql in [
        "DELETE FROM app_oauth_challenges WHERE grant_id IN
             (SELECT id FROM oauth_access_grants WHERE application_id = ?)",
        "DELETE FROM oauth_access_grants WHERE application_id = ?",
        "DELETE FROM oauth_access_tokens WHERE application_id = ?",
        "UPDATE mobile_devices SET oauth_application_id = NULL WHERE oauth_application_id = ?",
        "DELETE FROM oauth_applications WHERE id = ?",
    ] {
        db.execute(sql, [client])?;
    }
    Ok(())
}

/// What a person agreed to.
pub struct Consent<'a> {
    pub client: i64,
    pub user: Id,
    pub redirect_uri: &'a str,
    pub scopes: &'a str,
    /// The challenge of PKCE and its method, `plain` or `S256`.
    pub challenge: Option<(&'a str, &'a str)>,
}

/// The code that the client exchanges for tokens.
pub fn grant(db: &Connection, consent: &Consent<'_>) -> Result<String> {
    let code = secret()?;
    let id: i64 = db.query_row(
        "INSERT INTO oauth_access_grants (resource_owner_id, application_id, token, expires_in, redirect_uri,
                                          scopes, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) RETURNING id",
        params![
            consent.user.to_string(),
            consent.client,
            hashed(&code),
            CODE_LIFE,
            consent.redirect_uri,
            consent.scopes,
            now()
        ],
        |row| row.get(0),
    )?;
    if let Some((challenge, method)) = consent.challenge {
        db.execute(
            "INSERT INTO app_oauth_challenges (grant_id, challenge, method) VALUES (?1, ?2, ?3)",
            params![id, challenge, method],
        )?;
    }
    Ok(code)
}

/// A code that was not used yet.
struct Grant {
    id: i64,
    user: String,
    scopes: String,
    challenge: Option<String>,
    method: Option<String>,
}

/// Uses up a code. Returns whose it was and for which scopes, or nothing if the code, the address or the
/// verifier is not right.
pub fn redeem(
    db: &Connection,
    client: &Client,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
) -> Result<Option<(Id, String)>> {
    let found: Option<Grant> = db
        .query_row(
            "SELECT g.id, g.resource_owner_id, g.scopes, c.challenge, c.method
             FROM oauth_access_grants g LEFT JOIN app_oauth_challenges c ON c.grant_id = g.id
             WHERE g.token = ?1 AND g.application_id = ?2 AND g.redirect_uri = ?3 AND g.revoked_at IS NULL
                 AND datetime(g.created_at, '+' || g.expires_in || ' seconds') > datetime(?4)",
            params![hashed(code), client.id, redirect_uri, now()],
            |row| {
                Ok(Grant {
                    id: row.get(0)?,
                    user: row.get(1)?,
                    scopes: row.get(2)?,
                    challenge: row.get(3)?,
                    method: row.get(4)?,
                })
            },
        )
        .optional()?;
    let Some(Grant {
        id,
        user,
        scopes,
        challenge,
        method,
    }) = found
    else {
        return Ok(None);
    };
    let is_proven = match (challenge, method.as_deref()) {
        (Some(challenge), Some("S256")) => challenge == challenge_of(verifier),
        (Some(challenge), _) => challenge == verifier,
        // A client with a secret may do without PKCE.
        (None, _) => client.confidential,
    };
    let Ok(user) = user.parse() else {
        return Ok(None);
    };
    if !is_proven {
        return Ok(None);
    }
    db.execute(
        "UPDATE oauth_access_grants SET revoked_at = ?2 WHERE id = ?1",
        params![id, now()],
    )?;
    Ok(Some((user, scopes)))
}

/// Tokens as they are given out, once.
pub struct Tokens {
    pub access: String,
    pub refresh: String,
    pub expires_in: i64,
    pub scopes: String,
    /// Seconds since 1970.
    pub created_at: u64,
}

pub fn issue(
    db: &Connection,
    client: i64,
    user: Id,
    scopes: &str,
    expires_in: i64,
) -> Result<Tokens> {
    let (access, refresh) = (secret()?, secret()?);
    let time = crate::clock::now();
    db.execute(
        "INSERT INTO oauth_access_tokens (resource_owner_id, application_id, token, refresh_token, expires_in,
                                          scopes, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            user.to_string(),
            client,
            hashed(&access),
            hashed(&refresh),
            expires_in,
            scopes,
            crate::clock::timestamp(time)
        ],
    )?;
    Ok(Tokens {
        access,
        refresh,
        expires_in,
        scopes: scopes.to_owned(),
        created_at: crate::clock::unix(time),
    })
}

/// Whose access token this is, and its scopes. Nothing if it is revoked or too old.
pub fn holder(db: &Connection, access: &str) -> Result<Option<(Id, String)>> {
    let found: Option<(Option<String>, String)> = db
        .query_row(
            "SELECT resource_owner_id, coalesce(scopes, '') FROM oauth_access_tokens
             WHERE token = ?1 AND revoked_at IS NULL
                 AND (expires_in IS NULL OR datetime(created_at, '+' || expires_in || ' seconds') > datetime(?2))",
            params![hashed(access), now()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(found.and_then(|(user, scopes)| Some((user?.parse().ok()?, scopes))))
}

/// Who a refresh token belongs to: its client, person and scopes. Refresh tokens do not get old.
pub fn refreshable(db: &Connection, refresh: &str) -> Result<Option<(i64, Id, String)>> {
    let found: Option<(i64, Option<String>, String)> = db
        .query_row(
            "SELECT application_id, resource_owner_id, coalesce(scopes, '') FROM oauth_access_tokens
             WHERE refresh_token = ? AND revoked_at IS NULL",
            [hashed(refresh)],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    Ok(found.and_then(|(client, user, scopes)| Some((client, user?.parse().ok()?, scopes))))
}

/// Ends the access token and the refresh token of one pair, found by either, if it is of this client.
pub fn revoke(db: &Connection, client: Option<i64>, token: &str) -> Result<()> {
    db.execute(
        "UPDATE oauth_access_tokens SET revoked_at = ?3
         WHERE (token = ?1 OR refresh_token = ?1) AND revoked_at IS NULL AND (?2 IS NULL OR application_id = ?2)",
        params![hashed(token), client, now()],
    )?;
    Ok(())
}

/// Ends everything that a client has of a person.
pub fn revoke_all(db: &Connection, client: i64, user: Id) -> Result<()> {
    for table in ["oauth_access_tokens", "oauth_access_grants"] {
        db.execute(
            &format!(
                "UPDATE {table} SET revoked_at = ?3
                 WHERE application_id = ?1 AND resource_owner_id = ?2 AND revoked_at IS NULL"
            ),
            params![client, user.to_string(), now()],
        )?;
    }
    Ok(())
}

/// The clients that a person gave access to: id and name.
pub fn authorized(db: &Connection, user: Id) -> Result<Vec<(i64, String)>> {
    let mut statement = db.prepare(
        "SELECT a.id, a.name FROM oauth_applications a WHERE EXISTS (
             SELECT 1 FROM oauth_access_tokens t WHERE t.application_id = a.id AND t.resource_owner_id = ?1
                 AND t.revoked_at IS NULL)
         ORDER BY a.name, a.id",
    )?;
    let rows = statement.query_map([user.to_string()], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_challenge_is_that_of_the_standard() {
        assert_eq!(
            challenge_of("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
