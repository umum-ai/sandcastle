//! The build index (PRD §9.3): `builds/<key>` in the Store names either a
//! claim (the execution and attempt building the key) or a hit (the image,
//! written only after its build succeeded). A miss is claimed by a
//! create-if-absent write; others needing the key wait for the claimant's
//! hit, and take a claim over (by a conditional write) only once the
//! Executor reports its execution dead.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::fault;
use crate::provider::{BuildFailure, Conflict, Executor, Store};

/// How long an execution waits on a live claimant's build.
const WAIT_DEADLINE: Duration = Duration::from_secs(3600);
const POLL: Duration = Duration::from_millis(500);

/// The lowercase hex SHA-256 of `bytes`.
pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The build key: a hash of what the image is built from. No service name
/// and no commit: identical contents share one key.
pub fn key(tree: &str, dockerfile: &str, target: Option<&str>, builder: &str) -> String {
    let input = json!({
        "tree": tree,
        "dockerfile": dockerfile,
        "target": target,
        "args": {},
        "output": "image",
        "builder": builder,
    });
    sha256(input.to_string().as_bytes())
}

/// `builds/<key>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    Claim {
        execution: String,
        attempt: String,
        /// The staging and seq the claimant builds for.
        name: String,
        seq: u64,
    },
    Hit {
        /// The image digest (locally the Docker image id).
        image: String,
        log: String,
        attempt: String,
        /// The staging and seq whose execution built it: a later start of
        /// that seq still reports it built.
        name: String,
        seq: u64,
    },
}

/// What a seq got for one service.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub digest: String,
    /// The log of the build, when this seq built it.
    pub built: Option<String>,
}

impl Image {
    /// The service's entry in the result block's `builds`.
    pub fn report(&self) -> Value {
        json!({
            "digest": self.digest,
            "status": if self.built.is_some() { "built" } else { "reused" },
            "log": self.built,
        })
    }
}

/// The index as one execution of one seq uses it.
pub struct Index<'a> {
    pub store: &'a dyn Store,
    pub executor: &'a dyn Executor,
    /// Where build logs go: `build-<key>-<attempt>.log`.
    pub logs: &'a Path,
    /// This execution.
    pub me: &'a str,
    pub name: &'a str,
    pub seq: u64,
}

fn failure(message: impl ToString) -> BuildFailure {
    BuildFailure {
        message: message.to_string(),
        excerpt: String::new(),
    }
}

impl Index<'_> {
    fn read(&self, key: &str) -> Result<Option<(Entry, u64)>> {
        Ok(match self.store.get(&format!("builds/{key}"))? {
            Some((bytes, generation)) => Some((serde_json::from_slice(&bytes)?, generation)),
            None => None,
        })
    }

    fn write(&self, key: &str, entry: &Entry, generation: u64) -> Result<Option<u64>> {
        let bytes = serde_json::to_vec_pretty(entry)?;
        match self.store.put(&format!("builds/{key}"), &bytes, generation) {
            Ok(generation) => Ok(Some(generation)),
            Err(e) if e.is::<Conflict>() => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The image of `key`: a hit, the build of a live claimant waited for, or
    /// built here by `build(attempt, log)` under a claim of this execution.
    pub fn image(
        &self,
        key: &str,
        build: impl Fn(&str, &Path) -> Result<String, BuildFailure>,
    ) -> Result<Image, BuildFailure> {
        let index = |e: anyhow::Error| failure(format!("build index {key}: {e:#}"));
        let deadline = Instant::now() + WAIT_DEADLINE;
        let mut waited_on = None;
        loop {
            let current = self.read(key).map_err(index)?;
            let generation = match &current {
                Some((
                    Entry::Hit {
                        image,
                        log,
                        name,
                        seq,
                        ..
                    },
                    _,
                )) => {
                    let ours = name == self.name && *seq == self.seq;
                    return Ok(Image {
                        digest: image.clone(),
                        built: ours.then(|| log.clone()),
                    });
                }
                Some((
                    Entry::Claim {
                        execution, attempt, ..
                    },
                    generation,
                )) => {
                    let live =
                        execution != self.me && self.executor.alive(execution).map_err(index)?;
                    if live {
                        if waited_on.as_ref() != Some(attempt) {
                            eprintln!(
                                "converge {}: waiting for build {key}, claimed by execution {execution} (attempt {attempt})",
                                self.name
                            );
                            waited_on = Some(attempt.clone());
                        }
                        if Instant::now() > deadline {
                            return Err(failure(format!(
                                "timed out waiting for build {key} of execution {execution}"
                            )));
                        }
                        std::thread::sleep(POLL);
                        continue;
                    }
                    // Dead (or this execution's own, from before): taken over.
                    *generation
                }
                None => 0,
            };
            let attempt = uuid::Uuid::new_v4().simple().to_string();
            let claim = Entry::Claim {
                execution: self.me.into(),
                attempt: attempt.clone(),
                name: self.name.into(),
                seq: self.seq,
            };
            let Some(claimed) = self.write(key, &claim, generation).map_err(index)? else {
                continue;
            };
            eprintln!(
                "converge {}: claimed build {key} (attempt {attempt})",
                self.name
            );
            fault::point("claim-build", None);
            let log = log_path(self.logs, key, &attempt);
            let image = match build(&attempt, &log) {
                Ok(image) => image,
                Err(failed) => {
                    // No hit: the next one needing the key builds it again.
                    if let Ok(Some((Entry::Claim { attempt: a, .. }, _))) = self.read(key)
                        && a == attempt
                    {
                        let _ = self.store.delete(&format!("builds/{key}"));
                    }
                    return Err(failed);
                }
            };
            let log = log.to_string_lossy().into_owned();
            let hit = Entry::Hit {
                image: image.clone(),
                log: log.clone(),
                attempt,
                name: self.name.into(),
                seq: self.seq,
            };
            if self.write(key, &hit, claimed).map_err(index)?.is_some() {
                return Ok(Image {
                    digest: image,
                    built: Some(log),
                });
            }
        }
    }
}

/// The path of a build log of `key` under `logs`, for `attempt`.
pub fn log_path(logs: &Path, key: &str, attempt: &str) -> PathBuf {
    logs.join(format!("build-{key}-{attempt}.log"))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::provider::mem::{MemStore, Starts};

    fn index<'a>(
        store: &'a MemStore,
        executor: &'a Starts,
        me: &'a str,
        name: &'a str,
        seq: u64,
    ) -> Index<'a> {
        Index {
            store,
            executor,
            logs: Path::new("/logs"),
            me,
            name,
            seq,
        }
    }

    #[test]
    fn keys_hold_the_content_not_the_commit() {
        let a = key("tree1", "Dockerfile", None, "buildx v1");
        assert_eq!(a, key("tree1", "Dockerfile", None, "buildx v1"));
        assert_eq!(a.len(), 64);
        for other in [
            key("tree2", "Dockerfile", None, "buildx v1"),
            key("tree1", "Other", None, "buildx v1"),
            key("tree1", "Dockerfile", Some("t"), "buildx v1"),
            key("tree1", "Dockerfile", None, "buildx v2"),
        ] {
            assert_ne!(a, other);
        }
    }

    #[test]
    fn a_miss_is_built_once_then_reused_and_attributed_per_seq() {
        let (store, executor) = (MemStore::default(), Starts::default());
        let builds = Mutex::new(vec![]);
        let build = |attempt: &str, log: &Path| {
            builds.lock().unwrap().push(attempt.to_string());
            assert_eq!(log, log_path(Path::new("/logs"), "k", attempt));
            Ok("sha256:img".to_string())
        };
        let first = index(&store, &executor, "e1", "demo", 1)
            .image("k", build)
            .unwrap();
        assert_eq!(first.digest, "sha256:img");
        let log = first.built.clone().unwrap();
        assert_eq!(first.report()["status"], "built");
        // A later start of the same seq still built it; another seq reused it.
        let again = index(&store, &executor, "e2", "demo", 1)
            .image("k", build)
            .unwrap();
        assert_eq!(again, first);
        let other = index(&store, &executor, "e3", "other", 1)
            .image("k", build)
            .unwrap();
        assert_eq!(other.built, None);
        assert_eq!(other.report()["status"], "reused");
        assert_eq!(other.report()["log"], Value::Null);
        assert_eq!(builds.lock().unwrap().len(), 1);
        assert!(log.ends_with(&format!("-{}.log", builds.lock().unwrap()[0])));
    }

    #[test]
    fn a_failed_build_leaves_no_hit() {
        let (store, executor) = (MemStore::default(), Starts::default());
        let failed = index(&store, &executor, "e1", "demo", 1).image("k", |_, _| {
            Err(BuildFailure {
                message: "no".into(),
                excerpt: String::new(),
            })
        });
        assert_eq!(failed.unwrap_err().message, "no");
        assert!(store.get("builds/k").unwrap().is_none());
        let built = index(&store, &executor, "e2", "demo", 2)
            .image("k", |_, _| Ok("sha256:x".into()))
            .unwrap();
        assert!(built.built.is_some());
    }

    #[test]
    fn a_dead_claim_is_taken_over_and_a_live_one_waited_for() {
        let (store, executor) = (MemStore::default(), Starts::default());
        let claim = |execution: &str| Entry::Claim {
            execution: execution.into(),
            attempt: "a0".into(),
            name: "demo".into(),
            seq: 1,
        };
        let bytes = serde_json::to_vec(&claim("dead")).unwrap();
        store.put("builds/k", &bytes, 0).unwrap();
        let taken = index(&store, &executor, "e2", "demo", 1)
            .image("k", |_, _| Ok("sha256:x".into()))
            .unwrap();
        assert!(taken.built.is_some());

        // A live claimant: the waiter takes its hit once written.
        executor.set_alive("live", true);
        let bytes = serde_json::to_vec(&claim("live")).unwrap();
        store.put("builds/w", &bytes, 0).unwrap();
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                index(&store, &executor, "e3", "other", 1)
                    .image("w", |_, _| panic!("built a claimed key"))
                    .unwrap()
            });
            std::thread::sleep(Duration::from_millis(700));
            let hit = Entry::Hit {
                image: "sha256:w".into(),
                log: "/logs/w.log".into(),
                attempt: "a0".into(),
                name: "demo".into(),
                seq: 1,
            };
            store
                .put("builds/w", &serde_json::to_vec(&hit).unwrap(), 1)
                .unwrap();
            let image = waiter.join().unwrap();
            assert_eq!((image.digest.as_str(), image.built), ("sha256:w", None));
        });
    }
}
