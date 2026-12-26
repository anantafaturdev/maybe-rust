//! Uploaded files. Names are laid out like those of Active Storage, so that the files of the Rails app can be copied
//! over as they are.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::auth::random;
use crate::error::{Error, Result};

pub struct Storage {
    root: PathBuf,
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

impl Storage {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Where a file is. Only letters and digits, so that a name can never lead out of the folder.
    fn path(&self, key: &str) -> Result<PathBuf> {
        let is_name = key.len() >= 4 && key.bytes().all(|b| b.is_ascii_alphanumeric());
        match (key.get(0..2), key.get(2..4)) {
            (Some(first), Some(second)) if is_name => {
                Ok(self.root.join(first).join(second).join(key))
            }
            _ => Err("not a file name of the storage".into()),
        }
    }

    /// Copies the file in, readable only by the app.
    pub fn put(&self, key: &str, source: &Path) -> Result<()> {
        let path = self.path(key)?;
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

    pub fn read(&self, key: &str) -> Result<Vec<u8>> {
        let path = self.path(key)?;
        fs::read(&path).map_err(|error| Error::from(error).at(path.display()))
    }

    /// Removes files. One that cannot be removed is only logged, because nothing points at it any more.
    pub fn delete_all(&self, keys: &[String]) {
        for key in keys {
            let removed = self.path(key).and_then(|path| Ok(fs::remove_file(path)?));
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
        let storage = Storage::new(root.clone());
        let source = root.with_extension("source");
        std::fs::write(&source, "content").unwrap();
        let key = new_key().unwrap();
        assert_eq!(key.len(), 28);
        storage.put(&key, &source).unwrap();
        assert_eq!(storage.read(&key).unwrap(), b"content");
        storage.delete_all(std::slice::from_ref(&key));
        assert!(storage.read(&key).is_err());
        for bad in ["", "ab", "../../etc/passwd", "ab/cd/efgh"] {
            assert!(storage.put(bad, &source).is_err(), "{bad}");
        }
        std::fs::remove_file(source).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
