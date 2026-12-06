//! The Store (PRD §8): durable records under keys, every write conditional on
//! the generation the writer read, as object stores with compare-and-swap
//! offer it.

use std::{collections::BTreeMap, sync::Mutex};

use tokio::sync::watch;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Versioned {
    /// Starts at 1 and grows with each write; a key deleted and written
    /// again goes on from the generation it had, so a generation read before
    /// the delete never matches again.
    pub generation: u64,
    pub value: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The record's generation is not the one the write expected.
    #[error("generation mismatch on {0}")]
    Conflict(String),
    #[error("store: {0}")]
    Io(String),
}

/// The keys every Store accepts: `/`-separated parts, each non-empty, not
/// starting with `.`, of ASCII letters, digits, `-`, `_` and `.`.
#[must_use]
pub fn valid_key(key: &str) -> bool {
    key.split('/').all(|part| {
        !part.is_empty()
            && !part.starts_with('.')
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    })
}

/// The error of a key outside [`valid_key`].
///
/// # Errors
///
/// When `key` is not a [`valid_key`].
pub fn check_key(key: &str) -> Result<(), StoreError> {
    if valid_key(key) {
        Ok(())
    } else {
        Err(StoreError::Io(format!("invalid key {key:?}")))
    }
}

pub trait Store: Send + Sync {
    /// The record at `key`; `None` when there is none.
    ///
    /// # Errors
    ///
    /// When the Store fails or the key is not valid.
    fn get(&self, key: &str) -> Result<Option<Versioned>, StoreError>;
    /// Writes `value` if the record's generation is `if_generation` (0: only
    /// if absent) and returns the new generation.
    ///
    /// # Errors
    ///
    /// A `Conflict` when the generation is not `if_generation`; else when the
    /// Store fails or the key is not valid.
    fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64, StoreError>;
    /// Deletes the record if its generation is `if_generation`; a Conflict
    /// when it is absent or at another generation.
    ///
    /// # Errors
    ///
    /// A `Conflict` when the record is absent or at another generation; else
    /// when the Store fails or the key is not valid.
    fn delete(&self, key: &str, if_generation: u64) -> Result<(), StoreError>;
    /// Every key that starts with `prefix`, sorted.
    ///
    /// # Errors
    ///
    /// When the Store fails.
    fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError>;
    /// Marked changed after each write or delete, where the Store can tell
    /// (the in-memory one); a waiter that has none polls on its clock.
    fn changes(&self) -> Option<watch::Receiver<()>> {
        None
    }
}

/// The in-memory Store of the acceptance tests.
#[derive(Default)]
pub struct MemStore(Mutex<Records>, watch::Sender<()>);

#[derive(Default)]
struct Records {
    live: BTreeMap<String, Versioned>,
    /// The last generation of each deleted key.
    gone: BTreeMap<String, u64>,
}

impl MemStore {
    /// Every key with its record, for tests to see what was written.
    ///
    /// # Panics
    ///
    /// When the lock on the records is poisoned.
    pub fn dump(&self) -> BTreeMap<String, Versioned> {
        self.0.lock().unwrap().live.clone()
    }
}

impl Store for MemStore {
    fn get(&self, key: &str) -> Result<Option<Versioned>, StoreError> {
        check_key(key)?;
        Ok(self.0.lock().unwrap().live.get(key).cloned())
    }

    fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64, StoreError> {
        check_key(key)?;
        let mut records = self.0.lock().unwrap();
        let current = records.live.get(key).map_or(0, |r| r.generation);
        if current != if_generation {
            return Err(StoreError::Conflict(key.into()));
        }
        let generation = current.max(records.gone.get(key).copied().unwrap_or(0)) + 1;
        let value = value.to_vec();
        records
            .live
            .insert(key.into(), Versioned { generation, value });
        drop(records);
        self.1.send_replace(());
        Ok(generation)
    }

    fn delete(&self, key: &str, if_generation: u64) -> Result<(), StoreError> {
        check_key(key)?;
        let mut records = self.0.lock().unwrap();
        match records.live.get(key) {
            Some(r) if r.generation == if_generation => {
                records.live.remove(key);
                records.gone.insert(key.into(), if_generation);
                drop(records);
                self.1.send_replace(());
                Ok(())
            }
            _ => Err(StoreError::Conflict(key.into())),
        }
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        let records = self.0.lock().unwrap();
        Ok(records
            .live
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect())
    }

    fn changes(&self) -> Option<watch::Receiver<()>> {
        Some(self.1.subscribe())
    }
}

/// The contract every Store passes; each adapter's tests run it.
///
/// # Panics
///
/// When the Store breaks the contract: an assertion fails or the Store returns
/// an error the contract does not expect.
pub fn contract(store: &dyn Store) {
    assert_eq!(store.get("journal/a").unwrap(), None);
    assert!(matches!(
        store.put("journal/a", b"x", 1),
        Err(StoreError::Conflict(_))
    ));
    assert_eq!(store.put("journal/a", b"one", 0).unwrap(), 1);
    assert!(matches!(
        store.put("journal/a", b"again", 0),
        Err(StoreError::Conflict(_))
    ));
    let read = store.get("journal/a").unwrap().unwrap();
    assert_eq!((read.generation, read.value.as_slice()), (1, &b"one"[..]));
    assert_eq!(store.put("journal/a", b"two", 1).unwrap(), 2);
    assert!(matches!(
        store.put("journal/a", b"stale", 1),
        Err(StoreError::Conflict(_))
    ));
    assert_eq!(store.get("journal/a").unwrap().unwrap().value, b"two");
    // Keys are independent, a prefix included.
    assert_eq!(store.get("journal/ab").unwrap(), None);
    assert_eq!(store.put("journal/ab", b"", 0).unwrap(), 1);
    assert_eq!(store.get("journal/ab").unwrap().unwrap().value, b"");
    assert_eq!(store.get("journal/a").unwrap().unwrap().generation, 2);
    // Listing enumerates the keys under a prefix, sorted.
    assert_eq!(store.put("other/b", b"", 0).unwrap(), 1);
    assert_eq!(store.list("journal/").unwrap(), ["journal/a", "journal/ab"]);
    assert_eq!(store.list("journal/ab").unwrap(), ["journal/ab"]);
    assert_eq!(
        store.list("").unwrap(),
        ["journal/a", "journal/ab", "other/b"]
    );
    assert_eq!(store.list("none/").unwrap(), Vec::<String>::new());
    // A delete is conditional on the generation, as a write is.
    assert!(matches!(
        store.delete("journal/a", 1),
        Err(StoreError::Conflict(_))
    ));
    assert!(matches!(
        store.delete("journal/none", 1),
        Err(StoreError::Conflict(_))
    ));
    store.delete("journal/a", 2).unwrap();
    assert_eq!(store.get("journal/a").unwrap(), None);
    assert_eq!(store.list("journal/").unwrap(), ["journal/ab"]);
    assert!(matches!(
        store.delete("journal/a", 2),
        Err(StoreError::Conflict(_))
    ));
    // Written again, the key goes on from its generation: a write or a
    // delete at a generation read before the delete conflicts.
    assert!(matches!(
        store.put("journal/a", b"stale", 2),
        Err(StoreError::Conflict(_))
    ));
    let again = store.put("journal/a", b"three", 0).unwrap();
    assert!(again > 2, "{again}");
    for stale in [1, 2] {
        assert!(matches!(
            store.put("journal/a", b"stale", stale),
            Err(StoreError::Conflict(_))
        ));
        assert!(matches!(
            store.delete("journal/a", stale),
            Err(StoreError::Conflict(_))
        ));
    }
    assert_eq!(store.get("journal/a").unwrap().unwrap().value, b"three");
    // One rule for keys: what one Store refuses, every one does.
    for bad in ["sweep/sha256:ab", "", "a//b", "a/.b", "../a", "a/b c"] {
        assert!(store.get(bad).is_err(), "{bad:?}");
        assert!(store.put(bad, b"", 0).is_err(), "{bad:?}");
        assert!(store.delete(bad, 1).is_err(), "{bad:?}");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_memory_store_keeps_the_contract() {
        super::contract(&super::MemStore::default());
    }
}
