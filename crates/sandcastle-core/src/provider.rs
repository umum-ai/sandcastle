//! The provider traits of PRD §8 the skeleton uses. An adapter implements them;
//! the core sees the cloud only through them.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::Result;

/// A write lost a generation race.
#[derive(Debug)]
pub struct Conflict;

impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("generation conflict")
    }
}

impl std::error::Error for Conflict {}

pub trait Store: Send + Sync {
    /// The value and its generation, or `None` when absent.
    fn get(&self, key: &str) -> Result<Option<(Vec<u8>, u64)>>;
    /// Writes only if the current generation is `if_generation` (0 = absent);
    /// fails with [`Conflict`] otherwise. Returns the new generation.
    fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64>;
    /// The keys directly under `dir` (`dir/<part>`), sorted.
    fn list(&self, dir: &str) -> Result<Vec<String>>;
}

pub trait Executor: Send + Sync {
    /// Starts one `sandcastle converge` execution with these arguments; returns
    /// once it is started, not when it ends.
    fn start(&self, args: &[String]) -> Result<()>;
}

pub struct BuildRequest {
    pub context: PathBuf,
    pub dockerfile: String,
    pub target: Option<String>,
}

#[derive(Debug)]
pub struct BuildFailure {
    pub message: String,
    /// The last lines of the build output.
    pub excerpt: String,
}

pub trait Builder: Send + Sync {
    /// Builds the image and returns the reference the stack runs it by.
    fn build(&self, request: &BuildRequest) -> Result<String, BuildFailure>;
}

pub trait StateBackend: Send + Sync {
    /// The backend type and its settings for the state of one staging.
    fn backend(&self, prefix: &str) -> Result<(String, BTreeMap<String, String>)>;
}

/// Teardown verification: what still carries the staging's labels (its name
/// and the owning instance's key).
pub trait Inventory: Send + Sync {
    fn labelled(&self, name: &str) -> Result<Vec<String>>;
}

/// An in-memory [`Store`] and an [`Executor`] that only records, for unit tests.
#[cfg(test)]
pub(crate) mod mem {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    pub struct MemStore(pub Mutex<BTreeMap<String, (Vec<u8>, u64)>>);

    impl Store for MemStore {
        fn get(&self, key: &str) -> Result<Option<(Vec<u8>, u64)>> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }

        fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64> {
            let mut map = self.0.lock().unwrap();
            let current = map.get(key).map_or(0, |(_, generation)| *generation);
            if current != if_generation {
                return Err(Conflict.into());
            }
            map.insert(key.into(), (value.to_vec(), current + 1));
            Ok(current + 1)
        }

        fn list(&self, dir: &str) -> Result<Vec<String>> {
            let prefix = format!("{dir}/");
            Ok(self
                .0
                .lock()
                .unwrap()
                .keys()
                .filter(|key| {
                    key.strip_prefix(&prefix)
                        .is_some_and(|rest| !rest.contains('/'))
                })
                .cloned()
                .collect())
        }
    }

    #[derive(Default)]
    pub struct Starts(pub Mutex<Vec<Vec<String>>>);

    impl Executor for Starts {
        fn start(&self, args: &[String]) -> Result<()> {
            self.0.lock().unwrap().push(args.to_vec());
            Ok(())
        }
    }
}
