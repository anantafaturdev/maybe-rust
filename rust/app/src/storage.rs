//! Uploaded files, in a folder or in a bucket of S3 or R2. Names are laid out like those of Active Storage, so that
//! the files of the Rails app can be copied over, or left in their bucket, as they are.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::auth::random;
use crate::config::Bucket;
use crate::error::{Error, Result};

mod s3;

pub enum Storage {
    Folder(PathBuf),
    Bucket(Bucket),
}

/// A file that is read a part at a time, because an export can be large.
pub struct Stored {
    pub length: Option<u64>,
    pub content: Box<dyn Read + Send>,
}

/// A new name for a file.
pub fn new_key() -> Result<String> {
    const ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let bytes = random::<28>()?;
    Ok(bytes
        .iter()
        .filter_map(|byte| ALPHABET.get(usize::from(*byte) % ALPHABET.len()))
        .map(|&byte| char::from(byte))
        .collect())
}

/// Only letters and digits, so that a name can never lead out of the folder or the bucket.
fn check(key: &str) -> Result<()> {
    if key.len() >= 4 && key.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Ok(())
    } else {
        Err("not a file name of the storage".into())
    }
}

/// Where a file is in the folder.
fn path(root: &Path, key: &str) -> Result<PathBuf> {
    check(key)?;
    match (key.get(0..2), key.get(2..4)) {
        (Some(first), Some(second)) => Ok(root.join(first).join(second).join(key)),
        _ => Err("not a file name of the storage".into()),
    }
}

impl Storage {
    /// What the database calls the place of a file, as Active Storage does.
    pub fn service(&self) -> &str {
        match self {
            Self::Folder(_) => "local",
            Self::Bucket(bucket) => &bucket.service,
        }
    }

    /// Copies the file in. In a folder, only the app can read it.
    pub fn put(&self, key: &str, source: &Path) -> Result<()> {
        let root = match self {
            Self::Folder(root) => root,
            Self::Bucket(bucket) => {
                check(key)?;
                return s3::put(bucket, key, source);
            }
        };
        let path = path(root, key)?;
        if let Some(folder) = path.parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(folder)
                .map_err(|error| Error::from(error).at(folder.display()))?;
        }
        let mut target = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .map_err(|error| Error::from(error).at(path.display()))?;
        io::copy(&mut File::open(source)?, &mut target)?;
        Ok(())
    }

    pub fn open(&self, key: &str) -> Result<Stored> {
        match self {
            Self::Folder(root) => {
                let path = path(root, key)?;
                let file =
                    File::open(&path).map_err(|error| Error::from(error).at(path.display()))?;
                Ok(Stored {
                    length: Some(file.metadata()?.len()),
                    content: Box::new(file),
                })
            }
            Self::Bucket(bucket) => {
                check(key)?;
                s3::get(bucket, key)
            }
        }
    }

    /// Removes files. One that cannot be removed is only logged, because nothing points at it any more.
    pub fn delete_all(&self, keys: &[String]) {
        for key in keys {
            let removed = match self {
                Self::Folder(root) => path(root, key).and_then(|path| Ok(fs::remove_file(path)?)),
                Self::Bucket(bucket) => check(key).and_then(|()| s3::delete(bucket, key)),
            };
            if let Err(error) = removed {
                eprintln!("a stored file was not removed: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_stay_in_the_folder() {
        let root = std::env::temp_dir().join(format!("app-storage-{}", std::process::id()));
        let storage = Storage::Folder(root.clone());
        let source = root.with_extension("source");
        std::fs::write(&source, "content").unwrap();
        let key = new_key().unwrap();
        assert_eq!(key.len(), 28);
        storage.put(&key, &source).unwrap();
        let mut stored = storage.open(&key).unwrap();
        let mut content = String::new();
        stored.content.read_to_string(&mut content).unwrap();
        assert_eq!((stored.length, content.as_str()), (Some(7), "content"));
        storage.delete_all(std::slice::from_ref(&key));
        assert!(storage.open(&key).is_err());
        for bad in ["", "ab", "../../etc/passwd", "ab/cd/efgh"] {
            assert!(storage.put(bad, &source).is_err(), "{bad}");
        }
        std::fs::remove_file(source).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
