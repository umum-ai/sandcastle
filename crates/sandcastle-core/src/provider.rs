//! The provider traits of PRD §8 the skeleton uses. An adapter implements them;
//! the core sees the cloud only through them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
    /// The keys directly under `dir` (`dir/<part>`), sorted; a key whose
    /// delete was cut short may be listed with no value until a delete of
    /// it finishes.
    fn list(&self, dir: &str) -> Result<Vec<String>>;
    /// Removes `dir` and every key under it, with every file the store keeps
    /// there (also what a delete cut short left behind); absent is no error.
    fn delete(&self, dir: &str) -> Result<()>;
}

pub trait Executor: Send + Sync {
    /// Starts the execution `execution` of `sandcastle converge` with these
    /// arguments; returns once it is spawned, not when it ends.
    fn start(&self, execution: &str, args: &[String]) -> Result<()>;
    /// True while any process of the execution lives (the converge or a
    /// descendant of it); false once it ended or if it never started.
    fn alive(&self, execution: &str) -> Result<bool>;
    /// True while a converge process of this instance for staging `name`
    /// lives, found from the process itself: what holds a lease of
    /// milestone 2, which names no process.
    fn converging(&self, name: &str) -> Result<bool>;
}

pub struct BuildRequest {
    pub context: PathBuf,
    pub dockerfile: String,
    pub target: Option<String>,
    /// The build attempt; the image is tagged with it.
    pub attempt: String,
    /// The file the build's output goes to.
    pub log: PathBuf,
    /// `Some(dir)`: the target stage's files are exported into `dir` (an
    /// `assets` output) instead of an image being made.
    pub export: Option<PathBuf>,
}

#[derive(Debug)]
pub struct BuildFailure {
    pub message: String,
    /// The last lines of the build output.
    pub excerpt: String,
    /// The build's whole output (empty when no build ran).
    pub output: String,
}

pub trait Builder: Send + Sync {
    /// The builder's version, part of every build key.
    fn version(&self) -> Result<String>;
    /// Builds the image and returns the reference the stack runs it by; for
    /// an export, the directory the files went to.
    fn build(&self, request: &BuildRequest) -> Result<String, BuildFailure>;
}

/// The instance's OCI registry of asset artifacts (PRD §8 `Registry`). An
/// artifact is only ever named by its manifest digest (`sha256:<hex>`): no
/// tag is read or trusted.
pub trait Registry: Send + Sync {
    /// True when the registry holds the artifact `digest`.
    fn exists(&self, digest: &str) -> Result<bool>;
    /// Pushes the files under `dir` as one artifact; its digest. The same
    /// files give the same artifact (and digest).
    fn push(&self, dir: &Path) -> Result<String>;
    /// Unpacks the artifact `digest` into `dest` (created; should be fresh).
    fn pull(&self, digest: &str, dest: &Path) -> Result<()>;
    /// Deletes the artifact `digest`; absent is no error.
    fn delete(&self, digest: &str) -> Result<()>;
}

pub trait StateBackend: Send + Sync {
    /// The backend type and its settings for the state of one staging.
    fn backend(&self, prefix: &str) -> Result<(String, BTreeMap<String, String>)>;
    /// True when the state of `prefix` holds no resource, or does not exist.
    fn empty(&self, prefix: &str) -> Result<bool>;
    /// Removes the state of `prefix`, if any.
    fn remove(&self, prefix: &str) -> Result<()>;
}

/// The migration jobs a stack creates inside a staging (its output
/// `sandcastle.migrate`): run by converge after apply, in order, one at a
/// time. A job runs in the staging, not as a child of converge, so it
/// outlives a killed execution. An adapter acts only on a job carrying both
/// labels of the staging (its name and the owning instance's key).
pub trait Jobs: Send + Sync {
    /// Starts job `job` of staging `name`; fails when the staging has no
    /// such job.
    fn start(&self, name: &str, job: &str) -> Result<()>;
    /// True while job `job` of staging `name` runs; false when it does not
    /// run or does not exist.
    fn running(&self, name: &str, job: &str) -> Result<bool>;
    /// Waits for the end of the job's current (or last) run; its exit code.
    fn wait(&self, name: &str, job: &str) -> Result<i64>;
    /// The whole output of the job's current (or last) run, never of an
    /// earlier run.
    fn log(&self, name: &str, job: &str) -> Result<String>;
}

/// Teardown verification: what still carries the staging's labels (its name
/// and the owning instance's key), of every kind of resource the adapter
/// creates (locally: containers and volumes).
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

        fn delete(&self, dir: &str) -> Result<()> {
            let prefix = format!("{dir}/");
            self.0
                .lock()
                .unwrap()
                .retain(|key, _| key != dir && !key.starts_with(&prefix));
            Ok(())
        }
    }

    /// Records the starts (execution, arguments); an execution is alive while
    /// it is in `live`, from its start (and `converging` answers for every name).
    #[derive(Default)]
    pub struct Starts {
        pub started: Mutex<Vec<(String, Vec<String>)>>,
        pub live: Mutex<std::collections::BTreeSet<String>>,
        pub converging: Mutex<bool>,
    }

    impl Starts {
        pub fn count(&self) -> usize {
            self.started.lock().unwrap().len()
        }

        /// The execution id of the last start.
        pub fn last(&self) -> String {
            self.started.lock().unwrap().last().unwrap().0.clone()
        }

        pub fn set_alive(&self, execution: &str, alive: bool) {
            let mut live = self.live.lock().unwrap();
            if alive {
                live.insert(execution.into());
            } else {
                live.remove(execution);
            }
        }
    }

    impl Executor for Starts {
        fn start(&self, execution: &str, args: &[String]) -> Result<()> {
            self.started
                .lock()
                .unwrap()
                .push((execution.into(), args.to_vec()));
            self.set_alive(execution, true);
            Ok(())
        }

        fn alive(&self, execution: &str) -> Result<bool> {
            Ok(self.live.lock().unwrap().contains(execution))
        }

        fn converging(&self, _name: &str) -> Result<bool> {
            Ok(*self.converging.lock().unwrap())
        }
    }
}
