//! The build index (PRD §9.3): `builds/<key>` in the Store names either a
//! claim (the execution and attempt building the key), a hit (the image,
//! written only after its build succeeded) or a failed attempt (claimed again
//! like a miss). A miss is claimed by a
//! create-if-absent write; others needing the key wait for the claimant's
//! hit, and take a claim over (by a conditional write) only once the
//! Executor reports its execution dead.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::Output;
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

/// The build key: a hash of what the image or the assets are built from
/// (`output` is `image` or `assets`). No service name and no commit:
/// identical contents share one key.
pub fn key(
    tree: &str,
    dockerfile: &str,
    target: Option<&str>,
    output: Output,
    builder: &str,
) -> String {
    let input = json!({
        "tree": tree,
        "dockerfile": dockerfile,
        "target": target,
        "args": {},
        "output": output.as_str(),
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
        /// The image digest (locally the Docker image id); for an `assets`
        /// key the artifact's digest, written once the registry accepted it.
        image: String,
        log: String,
        attempt: String,
        /// The staging and seq whose execution built it: a later start of
        /// that seq still reports it built.
        name: String,
        seq: u64,
    },
    /// The last attempt's build failed: no image, the next one needing the
    /// key claims it again. Written over the claim rather than deleting it,
    /// so the key's generation never repeats and a stale read of the failed
    /// claim cannot take over a later live one.
    Failed { attempt: String, log: String },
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
        output: String::new(),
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
    /// A hit whose image `gone` says is gone (an asset artifact deleted from
    /// the registry) is claimed over, by a conditional write, like a miss.
    pub fn image(
        &self,
        key: &str,
        gone: impl Fn(&str) -> Result<bool>,
        build: impl Fn(&str, &Path) -> Result<String, BuildFailure>,
    ) -> Result<Image, BuildFailure> {
        let index = |e: anyhow::Error| failure(format!("build index {key}: {e:#}"));
        let deadline = Instant::now() + WAIT_DEADLINE;
        let mut waited_on = None;
        loop {
            let current = self.read(key).map_err(index)?;
            let generation = match &current {
                Some((Entry::Hit { image, .. }, generation)) if gone(image).map_err(index)? => {
                    eprintln!(
                        "converge {}: the artifact {image} of build {key} is gone: building it again",
                        self.name
                    );
                    *generation
                }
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
                Some((Entry::Failed { .. }, generation)) => *generation,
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
                    let entry = Entry::Failed {
                        attempt,
                        log: log.to_string_lossy().into_owned(),
                    };
                    let _ = self.write(key, &entry, claimed);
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
        let image = Output::Image;
        let a = key("tree1", "Dockerfile", None, image, "buildx v1");
        assert_eq!(a, key("tree1", "Dockerfile", None, image, "buildx v1"));
        assert_eq!(a.len(), 64);
        for other in [
            key("tree2", "Dockerfile", None, image, "buildx v1"),
            key("tree1", "Other", None, image, "buildx v1"),
            key("tree1", "Dockerfile", Some("t"), image, "buildx v1"),
            key("tree1", "Dockerfile", None, image, "buildx v2"),
            key("tree1", "Dockerfile", None, Output::Assets, "buildx v1"),
        ] {
            assert_ne!(a, other);
        }
        // An image key is the one milestones 5–7 computed: their hits are reused.
        let milestone_7 = json!({
            "tree": "tree1", "dockerfile": "Dockerfile", "target": null,
            "args": {}, "output": "image", "builder": "buildx v1",
        });
        assert_eq!(a, sha256(milestone_7.to_string().as_bytes()));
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
            .image("k", |_| Ok(false), build)
            .unwrap();
        assert_eq!(first.digest, "sha256:img");
        let log = first.built.clone().unwrap();
        assert_eq!(first.report()["status"], "built");
        // A later start of the same seq still built it; another seq reused it.
        let again = index(&store, &executor, "e2", "demo", 1)
            .image("k", |_| Ok(false), build)
            .unwrap();
        assert_eq!(again, first);
        let other = index(&store, &executor, "e3", "other", 1)
            .image("k", |_| Ok(false), build)
            .unwrap();
        assert_eq!(other.built, None);
        assert_eq!(other.report()["status"], "reused");
        assert_eq!(other.report()["log"], Value::Null);
        assert_eq!(builds.lock().unwrap().len(), 1);
        assert!(log.ends_with(&format!("-{}.log", builds.lock().unwrap()[0])));
    }

    #[test]
    fn a_hit_whose_artifact_is_gone_is_built_again_once_under_its_key() {
        let (store, executor) = (MemStore::default(), Starts::default());
        let builds = Mutex::new(0);
        let build = |_: &str, _: &Path| {
            *builds.lock().unwrap() += 1;
            Ok("sha256:a".to_string())
        };
        index(&store, &executor, "e1", "demo", 1)
            .image("k", |_| Ok(false), build)
            .unwrap();
        // Gone: the next seq (an update, or another name reusing the hit)
        // builds it again, attributed to itself; once back, it is reused.
        let again = index(&store, &executor, "e2", "other", 1)
            .image("k", |_| Ok(true), build)
            .unwrap();
        assert_eq!(again.digest, "sha256:a");
        assert_eq!(again.report()["status"], "built");
        let reused = index(&store, &executor, "e3", "demo", 2)
            .image("k", |_| Ok(false), build)
            .unwrap();
        assert_eq!(reused.report()["status"], "reused");
        assert_eq!(*builds.lock().unwrap(), 2);
        let (bytes, generation) = store.get("builds/k").unwrap().unwrap();
        let entry: Entry = serde_json::from_slice(&bytes).unwrap();
        assert!(
            matches!(&entry, Entry::Hit { name, seq: 1, .. } if name == "other"),
            "{entry:?}"
        );
        assert_eq!(generation, 4);
        // A look-up that fails fails the build, naming the key.
        let failed = index(&store, &executor, "e4", "demo", 3)
            .image("k", |_| anyhow::bail!("unreachable"), build)
            .unwrap_err();
        assert!(
            failed.message.contains("build index k: unreachable"),
            "{}",
            failed.message
        );
    }

    #[test]
    fn a_failed_build_leaves_no_hit() {
        let (store, executor) = (MemStore::default(), Starts::default());
        let failed = index(&store, &executor, "e1", "demo", 1).image(
            "k",
            |_| Ok(false),
            |_, _| {
                Err(BuildFailure {
                    message: "no".into(),
                    excerpt: String::new(),
                    output: String::new(),
                })
            },
        );
        assert_eq!(failed.unwrap_err().message, "no");
        let (bytes, generation) = store.get("builds/k").unwrap().unwrap();
        let entry: Entry = serde_json::from_slice(&bytes).unwrap();
        assert!(matches!(entry, Entry::Failed { .. }), "{entry:?}");
        assert_eq!(generation, 2);
        let built = index(&store, &executor, "e2", "demo", 2)
            .image("k", |_| Ok(false), |_, _| Ok("sha256:x".into()))
            .unwrap();
        assert!(built.built.is_some());
    }

    /// Serves its first read of a key from before: a waiter that read the
    /// claim of an attempt which has failed since.
    struct Stale<'a> {
        store: &'a MemStore,
        first: Mutex<Option<(Vec<u8>, u64)>>,
    }

    impl Store for Stale<'_> {
        fn get(&self, key: &str) -> Result<Option<(Vec<u8>, u64)>> {
            match self.first.lock().unwrap().take() {
                Some(old) => Ok(Some(old)),
                None => self.store.get(key),
            }
        }
        fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64> {
            self.store.put(key, value, if_generation)
        }
        fn list(&self, dir: &str) -> Result<Vec<String>> {
            self.store.list(dir)
        }
        fn delete(&self, dir: &str) -> Result<()> {
            self.store.delete(dir)
        }
    }

    #[test]
    fn a_stale_read_of_a_failed_claim_does_not_take_over_the_next_one() {
        let (store, executor) = (MemStore::default(), Starts::default());
        // e1 claims and fails (it is dead once its converge ended).
        let fail = |_: &str, _: &Path| {
            Err(BuildFailure {
                message: "no".into(),
                excerpt: String::new(),
                output: String::new(),
            })
        };
        let stale = Mutex::new(None);
        index(&store, &executor, "e1", "demo", 1)
            .image(
                "k",
                |_| Ok(false),
                |attempt, log| {
                    *stale.lock().unwrap() = store.get("builds/k").unwrap();
                    fail(attempt, log)
                },
            )
            .unwrap_err();
        // e2 claims the key again and builds, alive.
        executor.set_alive("e2", true);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let owner = scope.spawn(|| {
                index(&store, &executor, "e2", "demo", 2)
                    .image(
                        "k",
                        |_| Ok(false),
                        |_, _| {
                            tx.send(()).unwrap();
                            std::thread::sleep(Duration::from_millis(700));
                            Ok("sha256:x".into())
                        },
                    )
                    .unwrap()
            });
            rx.recv().unwrap();
            // e3 acts on its read of e1's claim: e1 is dead, but e2 holds it.
            let waiter = Stale {
                store: &store,
                first: Mutex::new(stale.lock().unwrap().take()),
            };
            let image = Index {
                store: &waiter,
                executor: &executor,
                logs: Path::new("/logs"),
                me: "e3",
                name: "other",
                seq: 1,
            }
            .image(
                "k",
                |_| Ok(false),
                |_, _| panic!("built a key claimed by a live execution"),
            )
            .unwrap();
            let built = owner.join().unwrap();
            assert_eq!((image.digest.as_str(), image.built), ("sha256:x", None));
            assert!(built.built.is_some());
        });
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
            .image("k", |_| Ok(false), |_, _| Ok("sha256:x".into()))
            .unwrap();
        assert!(taken.built.is_some());

        // A live claimant: the waiter takes its hit once written.
        executor.set_alive("live", true);
        let bytes = serde_json::to_vec(&claim("live")).unwrap();
        store.put("builds/w", &bytes, 0).unwrap();
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                index(&store, &executor, "e3", "other", 1)
                    .image("w", |_| Ok(false), |_, _| panic!("built a claimed key"))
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
