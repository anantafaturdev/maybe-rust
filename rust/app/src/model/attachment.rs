//! Which stored file belongs to what.

use rusqlite::{Connection, OptionalExtension, params};

use super::now;
use crate::error::Result;
use crate::id::Id;

pub const PROFILE_IMAGE: &str = "profile_image";

pub struct Blob {
    pub key: String,
    pub filename: String,
    pub content_type: String,
}

pub struct New<'a> {
    pub key: &'a str,
    pub filename: &'a str,
    pub content_type: &'a str,
    pub size: u64,
    /// Where the file is, as `Storage::service` says.
    pub service: &'a str,
}

pub fn find(db: &Connection, record_type: &str, record: Id, name: &str) -> Result<Option<Blob>> {
    Ok(db
        .query_row(
            "SELECT b.key, b.filename, coalesce(b.content_type, 'application/octet-stream')
             FROM active_storage_attachments a JOIN active_storage_blobs b ON b.id = a.blob_id
             WHERE a.record_type = ?1 AND a.record_id = ?2 AND a.name = ?3",
            params![record_type, record, name],
            |row| {
                Ok(Blob {
                    key: row.get(0)?,
                    filename: row.get(1)?,
                    content_type: row.get(2)?,
                })
            },
        )
        .optional()?)
}

/// Puts a file in the place of the one with this name. Returns the keys of the files that can be removed, after the
/// change was saved.
pub fn attach(
    db: &Connection,
    record_type: &str,
    record: Id,
    name: &str,
    new: &New<'_>,
) -> Result<Vec<String>> {
    let old = detach(db, record_type, record, Some(name))?;
    let size = i64::try_from(new.size).unwrap_or(i64::MAX);
    let blob: Id = db.query_row(
        "INSERT INTO active_storage_blobs (key, filename, content_type, service_name, byte_size, created_at)
         VALUES (?1, ?2, ?3, ?6, ?4, ?5) RETURNING id",
        params![
            new.key,
            new.filename,
            new.content_type,
            size,
            now(),
            new.service
        ],
        |row| row.get(0),
    )?;
    db.execute(
        "INSERT INTO active_storage_attachments (name, record_type, record_id, blob_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![name, record_type, record, blob, now()],
    )?;
    Ok(old)
}

/// Forgets the files of a record, with one name or all of them. Returns their keys, to remove them afterwards.
pub fn detach(
    db: &Connection,
    record_type: &str,
    record: Id,
    name: Option<&str>,
) -> Result<Vec<String>> {
    let mut statement = db.prepare(
        "DELETE FROM active_storage_attachments
         WHERE record_type = ?1 AND record_id = ?2 AND (?3 IS NULL OR name = ?3) RETURNING blob_id",
    )?;
    let rows = statement.query_map(params![record_type, record, name], |row| row.get(0))?;
    let blobs: Vec<Id> = rows.collect::<rusqlite::Result<_>>()?;
    let mut keys = Vec::new();
    for blob in blobs {
        db.execute(
            "DELETE FROM active_storage_variant_records WHERE blob_id = ?",
            [blob],
        )?;
        let key: Option<String> = db
            .query_row(
                "DELETE FROM active_storage_blobs WHERE id = ?1
                 AND NOT EXISTS (SELECT 1 FROM active_storage_attachments WHERE blob_id = ?1) RETURNING key",
                [blob],
                |row| row.get(0),
            )
            .optional()?;
        keys.extend(key);
    }
    Ok(keys)
}
