//! The filesystem Store: one file per key under a directory.
//!
//! A key is written by atomic rename under an exclusive lock file, so that `serve` and every
//! `converge` process share it safely. A deleted key leaves a tombstone,
//! `.<name>.gone` beside it, holding its last generation.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use sandcastle_core::store::{Store, StoreError, Versioned, check_key};

pub struct FsStore {
    root: PathBuf,
}

fn io(e: impl std::fmt::Display) -> StoreError {
    StoreError::Io(e.to_string())
}

impl FsStore {
    /// Opens the store under `root`, creating the directory.
    ///
    /// # Errors
    ///
    /// When the directory cannot be created.
    pub fn open(root: &Path) -> Result<Self, StoreError> {
        fs::create_dir_all(root).map_err(io)?;
        Ok(Self { root: root.into() })
    }

    fn path(&self, key: &str) -> Result<PathBuf, StoreError> {
        check_key(key)?;
        Ok(self.root.join(key))
    }

    /// Holds the store's lock until the returned file drops.
    fn lock(&self) -> Result<fs::File, StoreError> {
        let lock = fs::File::create(self.root.join(".lock")).map_err(io)?;
        lock.lock().map_err(io)?;
        Ok(lock)
    }

    /// Writes `bytes` to `path` by an atomic rename.
    fn publish(&self, path: &Path, bytes: &[&[u8]]) -> Result<(), StoreError> {
        let dir = path.parent().expect("a key has a parent");
        fs::create_dir_all(dir).map_err(io)?;
        let temp = self.root.join(".tmp");
        let mut file = fs::File::create(&temp).map_err(io)?;
        bytes
            .iter()
            .try_for_each(|b| file.write_all(b))
            .and_then(|()| file.sync_all())
            .map_err(io)?;
        fs::rename(&temp, path).map_err(io)
    }
}

/// The tombstone of the record at `path`.
fn tombstone(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .expect("a key names a file")
        .to_string_lossy();
    path.with_file_name(format!(".{name}.gone"))
}

/// A record file holds its generation on the first line, then the value.
fn read(path: &Path) -> Result<Option<Versioned>, StoreError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(e)),
    };
    let newline = bytes.iter().position(|b| *b == b'\n');
    let generation = newline
        .and_then(|n| std::str::from_utf8(&bytes[..n]).ok()?.parse().ok())
        .ok_or_else(|| io(format!("{} is not a record", path.display())))?;
    let value = bytes[newline.unwrap_or(0) + 1..].to_vec();
    Ok(Some(Versioned { generation, value }))
}

impl Store for FsStore {
    fn get(&self, key: &str) -> Result<Option<Versioned>, StoreError> {
        read(&self.path(key)?)
    }

    fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64, StoreError> {
        let path = self.path(key)?;
        let _lock = self.lock()?;
        let current = read(&path)?.map_or(0, |r| r.generation);
        if current != if_generation {
            return Err(StoreError::Conflict(key.into()));
        }
        let gone = match fs::read_to_string(tombstone(&path)) {
            Ok(text) => text.trim().parse().map_err(io)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(e) => return Err(io(e)),
        };
        let generation = current.max(gone) + 1;
        self.publish(&path, &[format!("{generation}\n").as_bytes(), value])?;
        Ok(generation)
    }

    fn delete(&self, key: &str, if_generation: u64) -> Result<(), StoreError> {
        let path = self.path(key)?;
        let _lock = self.lock()?;
        if read(&path)?.map(|r| r.generation) != Some(if_generation) {
            return Err(StoreError::Conflict(key.into()));
        }
        // The tombstone first: a delete stopped in between left the record.
        self.publish(&tombstone(&path), &[if_generation.to_string().as_bytes()])?;
        fs::remove_file(&path).map_err(io)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        let mut keys = Vec::new();
        walk(&self.root, "", &mut keys)?;
        keys.retain(|k| k.starts_with(prefix));
        keys.sort();
        Ok(keys)
    }
}

/// Every record file under `dir` as its key; the lock and temporary files
/// (`.`-names, which no key holds) are skipped.
fn walk(dir: &Path, prefix: &str, keys: &mut Vec<String>) -> Result<(), StoreError> {
    for entry in fs::read_dir(dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let key = format!("{prefix}{name}");
        if entry.file_type().map_err(io)?.is_dir() {
            walk(&entry.path(), &format!("{key}/"), keys)?;
        } else {
            keys.push(key);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filesystem_store_keeps_the_contract() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsStore::open(dir.path()).unwrap();
        sandcastle_core::store::contract(&store);
        // A second handle on the same directory sees the same records.
        let again = FsStore::open(dir.path()).unwrap();
        assert_eq!(again.get("journal/a").unwrap().unwrap().generation, 3);
        assert!(store.get("../escape").is_err());
        assert!(store.put("journal/.lock", b"", 0).is_err());
        // A tombstone is no key, and a second handle sees its generation.
        assert_eq!(again.list("journal/").unwrap(), ["journal/a", "journal/ab"]);
        again.delete("journal/a", 3).unwrap();
        assert_eq!(store.put("journal/a", b"four", 0).unwrap(), 4);
    }
}
