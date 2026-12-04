//! The Store (PRD §8): durable records under keys, every write conditional on
//! the generation the writer read, as object stores with compare-and-swap
//! offer it.

use std::{collections::BTreeMap, sync::Mutex};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Versioned {
    /// Starts at 1 and grows with each write.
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

pub trait Store: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<Versioned>, StoreError>;
    /// Writes `value` if the record's generation is `if_generation` (0: only
    /// if absent) and returns the new generation.
    fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64, StoreError>;
}

/// The in-memory Store of the acceptance tests.
#[derive(Default)]
pub struct MemStore(Mutex<BTreeMap<String, Versioned>>);

impl MemStore {
    /// Every key with its record, for tests to see what was written.
    pub fn dump(&self) -> BTreeMap<String, Versioned> {
        self.0.lock().unwrap().clone()
    }
}

impl Store for MemStore {
    fn get(&self, key: &str) -> Result<Option<Versioned>, StoreError> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }

    fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64, StoreError> {
        let mut records = self.0.lock().unwrap();
        let current = records.get(key).map_or(0, |r| r.generation);
        if current != if_generation {
            return Err(StoreError::Conflict(key.into()));
        }
        let generation = current + 1;
        let value = value.to_vec();
        records.insert(key.into(), Versioned { generation, value });
        Ok(generation)
    }
}

/// The contract every Store passes; each adapter's tests run it.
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
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_memory_store_keeps_the_contract() {
        super::contract(&super::MemStore::default());
    }
}
