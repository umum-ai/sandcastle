//! The gates a test holds a step at, and the Store that a test can gate,
//! fail or watch.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
};

use sandcastle_core::store::{MemStore, Store, StoreError, Versioned};
use tokio::sync::{Notify, oneshot};

/// Holds a tool run of a step in flight: `build`, `apply`, `migrate` or `destroy` of a
/// staging (or GitHub's `resolve` or `file` of a repository), held at its start until the test releases it, as a long run of
/// the real tool would be.
#[derive(Default)]
pub struct Gates {
    pub holds: Mutex<BTreeMap<(String, String), oneshot::Receiver<()>>>,
    /// Signalled each time a held run starts waiting.
    pub entered: Notify,
}

impl Gates {
    pub(super) async fn pass(&self, step: &str, name: &str) {
        let key = (step.to_owned(), name.to_owned());
        let held = self.holds.lock().unwrap().remove(&key);
        if let Some(wait) = held {
            self.entered.notify_one();
            let _ = wait.await;
        }
    }
}

/// A Store with one gate: a put that matches the gate's
/// predicate signals `entered` and blocks its thread (as a slow write
/// would) until the test releases it, then writes as asked. Dropping the
/// sender instead discards the write: it fails and never lands, as the
/// write of a `serve` killed meanwhile. Tests that use it run on a
/// multi-thread runtime.
pub struct GatedStore {
    /// The in-memory Store, or the one a test gave ([`GatedStore::over`]).
    pub inner: Box<dyn Store>,
    pub gate: Mutex<Option<(PutFilter, std::sync::mpsc::Receiver<()>)>>,
    pub delete_gate: Mutex<Option<(PutFilter, std::sync::mpsc::Receiver<()>)>>,
    pub list_gate: Mutex<Option<(PutFilter, std::sync::mpsc::Receiver<()>)>>,
    pub entered: Notify,
    /// While set, every call on a key it accepts fails, as a Store that
    /// cannot be reached (or whose credentials are refused) answers.
    pub failing: Mutex<Option<KeyFilter>>,
    /// While set, every call is noted, and some of them meet a fault
    /// ([`Watched`]).
    pub watched: Mutex<Option<Watched>>,
}

/// The calls of a Store since a test began to watch them (`put builds/…`),
/// in order, and the faults it meets from the `from`th on, one after the
/// other: each at the next call that begins as it says, and whether that was
/// done and only its answer lost.
#[derive(Default)]
pub struct Watched {
    pub calls: Vec<String>,
    pub from: usize,
    /// Whether only the calls the test's own task makes are noted and meet a
    /// fault, not those of a task a run spawns (its renewals).
    pub own: bool,
    pub faults: VecDeque<(String, bool)>,
}

impl Watched {
    /// One fault, at the call of that place, if any.
    pub fn once(fault: Option<(usize, bool)>) -> Self {
        Self {
            calls: Vec::new(),
            from: fault.map_or(0, |(at, _)| at),
            own: false,
            faults: fault
                .map(|(_, done)| (String::new(), done))
                .into_iter()
                .collect(),
        }
    }
}

pub type KeyFilter = Box<dyn Fn(&str) -> bool + Send + Sync>;

type PutFilter = Box<dyn Fn(&str, &[u8]) -> bool + Send + Sync>;

impl Default for GatedStore {
    fn default() -> Self {
        Self::over(Box::new(MemStore::default()))
    }
}

impl GatedStore {
    pub fn over(inner: Box<dyn Store>) -> Self {
        Self {
            inner,
            gate: Mutex::default(),
            delete_gate: Mutex::default(),
            list_gate: Mutex::default(),
            entered: Notify::default(),
            failing: Mutex::default(),
            watched: Mutex::default(),
        }
    }

    pub fn dump(&self) -> BTreeMap<String, Versioned> {
        let keys = self.inner.list("").unwrap().into_iter();
        keys.filter_map(|key| self.inner.get(&key).unwrap().map(|record| (key, record)))
            .collect()
    }

    /// The failure of a call on `key` while it fails.
    fn down(&self, key: &str) -> Result<(), StoreError> {
        match &*self.failing.lock().unwrap() {
            Some(when) if when(key) => Err(StoreError::Io(format!("{key}: unreachable"))),
            _ => Ok(()),
        }
    }

    /// Does the call `op` on `key`, unless it is to fail.
    fn call<T>(
        &self,
        op: &str,
        key: &str,
        run: impl FnOnce() -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        self.down(key)?;
        let call = format!("{op} {key}");
        // the test's own task, the runtime's `block_on`, has no id
        let of_test = tokio::task::try_id().is_none();
        let mut watched = self.watched.lock().unwrap();
        let watching = watched.as_mut().filter(|w| of_test || !w.own);
        let fault = watching.and_then(|watched| {
            watched.calls.push(call.clone());
            let due = watched.calls.len() > watched.from;
            let next = watched.faults.front();
            let hit = due && next.is_some_and(|(begins, _)| call.starts_with(begins));
            hit.then(|| watched.faults.pop_front()).flatten()
        });
        drop(watched);
        match fault {
            None => run(),
            Some((_, done)) => {
                if done {
                    let _ = run();
                }
                Err(StoreError::Io(format!("{call}: connection reset by peer")))
            }
        }
    }

    /// Waits at `gate` when its filter accepts the write; `false` when the
    /// write is to be discarded.
    fn pass(
        &self,
        gate: &Mutex<Option<(PutFilter, std::sync::mpsc::Receiver<()>)>>,
        key: &str,
        value: &[u8],
    ) -> bool {
        let held = {
            let mut gate = gate.lock().unwrap();
            match gate.take() {
                Some((when, wait)) if when(key, value) => Some(wait),
                other => {
                    *gate = other;
                    None
                }
            }
        };
        let Some(wait) = held else {
            return true;
        };
        self.entered.notify_one();
        match wait.try_recv() {
            Ok(()) => return true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return false,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        // the runtime's other tasks run on, as beside Cloud Storage's Store
        tokio::task::block_in_place(|| wait.recv().is_ok())
    }
}

impl Store for GatedStore {
    fn get(&self, key: &str) -> Result<Option<Versioned>, StoreError> {
        self.call("get", key, || self.inner.get(key))
    }

    fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64, StoreError> {
        self.call("put", key, || {
            if !self.pass(&self.gate, key, value) {
                return Err(StoreError::Io(format!("{key}: the write was discarded")));
            }
            self.inner.put(key, value, if_generation)
        })
    }

    fn delete(&self, key: &str, if_generation: u64) -> Result<(), StoreError> {
        self.call("delete", key, || {
            if !self.pass(&self.delete_gate, key, &[]) {
                return Err(StoreError::Io(format!("{key}: the delete was discarded")));
            }
            self.inner.delete(key, if_generation)
        })
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        self.call("list", prefix, || {
            if !self.pass(&self.list_gate, prefix, &[]) {
                return Err(StoreError::Io(format!("{prefix}: the list was discarded")));
            }
            self.inner.list(prefix)
        })
    }

    fn changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        self.inner.changes()
    }
}
