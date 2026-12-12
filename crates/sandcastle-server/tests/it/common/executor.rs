//! The Executor double, with liveness: the executions it starts, holds and
//! kills.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};

use async_trait::async_trait;
use sandcastle_core::providers::{Executor, Launch};
use tokio::sync::{Notify, oneshot};

use super::root_plans::{DriftStart, RootStart};

/// A start to hold (name, seq) and the channel that releases it: `Ok` lets
/// it succeed, `Err` makes it fail with that message.
pub type Hold = ((String, u64), oneshot::Receiver<Result<(), String>>);

/// Records each start and gives it the id `exec-<n>`; an execution lives
/// from its launch until the test ends or kills it (the harness ends it when
/// its run returns). Like `LocalExecutor`, a start marks its key as begun,
/// spawns its child (found by its key while it lives) and records the
/// child's id by its key (found alive or dead); a test that kills a launcher
/// between those takes the record back ([`FakeExecutor::lose`]) and kills
/// the child, each on its own. The
/// processes of `serve` (`serve-<n>`) live in the same table. A start can be held: the start of `hold`'s name and seq
/// is launched, signals `held` and returns only once the test sends on its
/// channel (an `Err` kills it and fails the start).
#[derive(Default)]
pub struct FakeExecutor {
    pub starts: Mutex<Vec<(String, u64)>>,
    pub limits: Mutex<BTreeMap<String, sandcastle_core::config::Limits>>,
    /// The repositories each start was given, in the order of `starts`.
    pub repos: Mutex<Vec<Vec<String>>>,
    pub ids: Mutex<Vec<String>>,
    pub alive: Mutex<BTreeSet<String>>,
    /// The keys whose launch began (the mark).
    pub begun: Mutex<BTreeSet<String>>,
    /// The child spawned with each key, found by it while it lives (its argv).
    pub spawned: Mutex<BTreeMap<String, String>>,
    /// The execution's id recorded by each key.
    pub keys: Mutex<BTreeMap<String, String>>,
    pub processes: Mutex<u32>,
    pub fail: Mutex<Option<String>>,
    pub hold: Mutex<Option<Hold>>,
    pub held: Notify,
    /// A liveness check to hold: the next one of that id waits until the
    /// test sends, then answers as of then.
    pub alive_hold: Mutex<Option<(String, oneshot::Receiver<()>)>>,
    /// Signalled when a held liveness check starts waiting.
    pub alive_held: Notify,
    /// Ids whose next liveness check cannot tell (fails), once each.
    pub alive_fails: Mutex<BTreeSet<String>>,
    /// Each root run started: its plan set, launch key and token, and the
    /// id it was given (`root-<n>`).
    pub roots: Mutex<Vec<RootStart>>,
    /// Each apply run started, as [`FakeExecutor::roots`] (`apply-<n>`).
    pub applies: Mutex<Vec<RootStart>>,
    /// The starts of drift runs.
    pub drifts: Mutex<Vec<DriftStart>>,
    /// Holds the next root run's start once recorded, signalling
    /// `root_held`, until the test sends.
    pub root_hold: Mutex<Option<oneshot::Receiver<()>>>,
    pub root_held: Notify,
}

impl FakeExecutor {
    pub fn starts(&self) -> Vec<(String, u64)> {
        self.starts.lock().unwrap().clone()
    }

    /// The id of the latest start of `name`.
    pub fn last(&self, name: &str) -> String {
        let i = self
            .starts
            .lock()
            .unwrap()
            .iter()
            .rposition(|(n, _)| n == name);
        let i = i.unwrap_or_else(|| panic!("no execution of {name} was started"));
        self.ids.lock().unwrap()[i].clone()
    }

    /// A new live process of `serve` (or `sandcastle reconcile`): its id.
    pub fn process(&self) -> String {
        let mut n = self.processes.lock().unwrap();
        *n += 1;
        let id = format!("serve-{n}");
        drop(n);
        self.alive.lock().unwrap().insert(id.clone());
        id
    }

    /// The record of the launch `key` is lost, as when its launcher dies
    /// before writing it: the mark and the child stay as they are.
    pub fn lose(&self, key: &str) {
        self.keys.lock().unwrap().remove(key);
    }

    /// The key the execution `id` was launched with (its `--launch`); none
    /// for an id this executor never started.
    pub fn key_of(&self, id: &str) -> String {
        let spawned = self.spawned.lock().unwrap().clone();
        let key = spawned.into_iter().find(|(_, child)| child == id);
        key.map_or_else(|| format!("never launched: {id}"), |(k, _)| k)
    }

    /// The execution ends or is killed: it lives no more.
    pub fn kill(&self, id: &str) {
        self.alive.lock().unwrap().remove(id);
    }

    pub fn lives(&self, id: &str) -> bool {
        self.alive.lock().unwrap().contains(id)
    }
}

#[async_trait]
impl Executor for FakeExecutor {
    async fn start(
        &self,
        name: &str,
        seq: u64,
        key: &str,
        repos: &[String],
        limits: &sandcastle_core::config::Limits,
    ) -> anyhow::Result<String> {
        self.begun.lock().unwrap().insert(key.into());
        let fail = self.fail.lock().unwrap().clone();
        if let Some(message) = fail {
            anyhow::bail!(message);
        }
        let id = {
            let mut ids = self.ids.lock().unwrap();
            let id = format!("exec-{}", ids.len() + 1);
            ids.push(id);
            ids.last().unwrap().clone()
        };
        self.limits
            .lock()
            .unwrap()
            .insert(id.clone(), limits.clone());
        self.alive.lock().unwrap().insert(id.clone());
        self.spawned.lock().unwrap().insert(key.into(), id.clone());
        self.keys.lock().unwrap().insert(key.into(), id.clone());
        self.starts.lock().unwrap().push((name.into(), seq));
        self.repos.lock().unwrap().push(repos.to_vec());
        let held = {
            let mut hold = self.hold.lock().unwrap();
            match hold.take() {
                Some((key, wait)) if key == (name.to_owned(), seq) => Some(wait),
                other => {
                    *hold = other;
                    None
                }
            }
        };
        if let Some(wait) = held {
            self.held.notify_one();
            if let Ok(Err(message)) = wait.await {
                self.kill(&id);
                anyhow::bail!(message);
            }
        }
        Ok(id)
    }

    async fn start_root(
        &self,
        run: &str,
        _attempt: u64,
        key: &str,
        token: &str,
    ) -> anyhow::Result<String> {
        let id = {
            let mut roots = self.roots.lock().unwrap();
            let id = format!("root-{}", roots.len() + 1);
            roots.push(RootStart {
                run: run.into(),
                key: key.into(),
                token: token.into(),
                id: id.clone(),
            });
            id
        };
        self.alive.lock().unwrap().insert(id.clone());
        self.spawned.lock().unwrap().insert(key.into(), id.clone());
        self.keys.lock().unwrap().insert(key.into(), id.clone());
        let held = self.root_hold.lock().unwrap().take();
        if let Some(wait) = held {
            self.root_held.notify_one();
            let _ = wait.await;
        }
        Ok(id)
    }

    async fn start_apply(&self, set: &str, key: &str, token: &str) -> anyhow::Result<String> {
        let mut applies = self.applies.lock().unwrap();
        let id = format!("apply-{}", applies.len() + 1);
        applies.push(RootStart {
            run: set.into(),
            key: key.into(),
            token: token.into(),
            id: id.clone(),
        });
        drop(applies);
        self.alive.lock().unwrap().insert(id.clone());
        self.spawned.lock().unwrap().insert(key.into(), id.clone());
        self.keys.lock().unwrap().insert(key.into(), id.clone());
        Ok(id)
    }

    async fn start_drift(
        &self,
        run: &str,
        key: &str,
        tokens: &BTreeMap<String, String>,
    ) -> anyhow::Result<String> {
        let mut drifts = self.drifts.lock().unwrap();
        let id = format!("drift-{}", drifts.len() + 1);
        drifts.push(DriftStart {
            run: run.into(),
            key: key.into(),
            tokens: tokens.clone(),
            id: id.clone(),
        });
        drop(drifts);
        self.alive.lock().unwrap().insert(id.clone());
        self.spawned.lock().unwrap().insert(key.into(), id.clone());
        self.keys.lock().unwrap().insert(key.into(), id.clone());
        Ok(id)
    }

    async fn alive(&self, id: &str) -> anyhow::Result<bool> {
        let held = {
            let mut slot = self.alive_hold.lock().unwrap();
            match slot.take() {
                Some((held, wait)) if held == id => Some(wait),
                other => {
                    *slot = other;
                    None
                }
            }
        };
        if let Some(wait) = held {
            self.alive_held.notify_one();
            let _ = wait.await;
        }
        if self.alive_fails.lock().unwrap().remove(id) {
            anyhow::bail!("reading the process table: permission denied");
        }
        Ok(self.lives(id))
    }

    async fn launched(&self, key: &str) -> anyhow::Result<Launch> {
        let id = self.keys.lock().unwrap().get(key).cloned();
        if let Some(id) = id {
            return Ok(Launch::Execution(id));
        }
        let child = self.spawned.lock().unwrap().get(key).cloned();
        Ok(match child.filter(|id| self.lives(id)) {
            Some(id) => Launch::Execution(id),
            None if self.begun.lock().unwrap().contains(key) => Launch::Lost,
            None => Launch::NotBegun,
        })
    }
}
