//! The lease of an execution of the roots, the same for a root run, an
//! apply run and a drift run, and how a pass tells that a start is dead.
//!
//! An execution takes the lease in its run's record only while the record
//! names its launch key and has no end, and only while the `Executor` says
//! that the execution itself lives: Cloud Run may start the container of an
//! execution it reported cancelled before any pass saw that. It holds the
//! lease until the record names another start or an end; each of its writes
//! asks again. Where the `Executor`'s report of an end is no proof that the
//! container stopped ([`Holder::renews`]), it renews the lease every
//! [`LEASE_RENEW`] while it runs, and counts alive for [`LEASE_LIVENESS`]
//! after its last renewal. It then renews a record of its own too
//! ([`super::starts`]), also once it lost the lease, for as long as its
//! process works: its tool may hold the lock of a root's state.
//!
//! A start whose launcher got an error has no known end: the launcher notes
//! when ([`Start::unanswered`]) and a pass settles it by its launch key.

use std::{sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};

use crate::{
    clock::Clock,
    ops::{LEASE_LIVENESS, LEASE_RENEW, OpError, Ops},
    providers::{Executor, Launch},
    store::{Store, StoreError},
};

use super::{
    event::unavailable,
    follow::Run,
    starts::{self, Started},
};

/// What a launch starts: the mark of it, written before the execution is
/// asked for and kept when the run's own record names a later start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchMark {
    pub kind: Run,
    /// The plan set's id, or the drift run's.
    pub run: String,
    pub attempt: u64,
    /// The execution launched, once its launcher read it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution: Option<String>,
}

/// An execution of the roots, as the holder of its run's lease.
pub struct Holder {
    /// Its id, as the `Executor` that launched it returned it.
    pub execution: String,
    /// The key it was launched with.
    pub launch: String,
    /// Whether it renews its lease, as [`crate::ops::Converge::renews`].
    pub renews: bool,
    pub clock: Arc<dyn Clock>,
    /// Tells whether this very execution lives.
    pub executor: Arc<dyn Executor>,
}

/// The record a run's execution holds its lease in.
pub(super) trait Leased: Sized {
    /// The record of the run `id` and its generation.
    fn read(store: &dyn Store, id: &str) -> Result<Option<(u64, Self)>, StoreError>;
    /// Writes it if the record is still at `generation`.
    fn put(&self, store: &dyn Store, id: &str, generation: u64) -> Result<bool, StoreError>;
    /// The launch key of its start, the execution holding its lease and
    /// when that renewed it last.
    fn lease(&mut self) -> (&str, &mut Option<String>, &mut Option<u64>);
    /// Whether its run has no end yet.
    fn open(&self) -> bool;
}

impl Holder {
    /// The renewal of a lease now; none where none is renewed.
    pub(super) fn renewal(&self) -> Option<u64> {
        self.renews.then(|| self.clock.now().as_secs())
    }

    /// Whether the `Executor` says that this execution lives.
    pub(super) async fn lives(&self) -> Result<bool, StoreError> {
        let lives = self.executor.alive(&self.execution).await;
        lives.map_err(|e| {
            let me = &self.execution;
            StoreError::Io(format!("whether this execution, {me}, lives: {e:#}"))
        })
    }

    /// Takes the lease of the run `id`: its record then; `None` when the
    /// lease is not this start's to take.
    pub(super) async fn take<R: Leased>(
        &self,
        store: &dyn Store,
        id: &str,
    ) -> Result<Option<R>, StoreError> {
        loop {
            let Some((generation, mut record)) = R::read(store, id)? else {
                return Ok(None);
            };
            let open = record.open();
            let (key, execution, _) = record.lease();
            if !open || key != self.launch || execution.is_some() || !self.lives().await? {
                return Ok(None);
            }
            let (_, execution, renewed) = record.lease();
            (*execution, *renewed) = (Some(self.execution.clone()), self.renewal());
            // again when another write came first: its launcher's, recording
            // this start
            if record.put(store, id, generation)? {
                return Ok(Some(record));
            }
        }
    }

    fn holds(&self, record: &mut impl Leased) -> bool {
        let open = record.open();
        let (key, execution, _) = record.lease();
        open && key == self.launch && execution.as_ref() == Some(&self.execution)
    }

    /// Whether this execution still holds the lease of the run `id`.
    pub(super) fn leads<R: Leased>(&self, store: &dyn Store, id: &str) -> Result<bool, StoreError> {
        Ok(R::read(store, id)?.is_some_and(|(_, mut record)| self.holds(&mut record)))
    }

    /// Writes `change` on the record of the run `id` while this execution
    /// holds its lease, read again when another write came first: `false`
    /// when it holds it no more.
    pub(super) fn update<R: Leased>(
        &self,
        store: &dyn Store,
        id: &str,
        change: impl Fn(&mut R),
    ) -> Result<bool, StoreError> {
        loop {
            let Some((generation, mut record)) = R::read(store, id)? else {
                return Ok(false);
            };
            if !self.holds(&mut record) {
                return Ok(false);
            }
            change(&mut record);
            if record.put(store, id, generation)? {
                return Ok(true);
            }
        }
    }

    /// Runs `work`, the lease of the run `id` renewed meanwhile. A lease
    /// lost stops nothing here: a tool cut short would leave its state's
    /// lock behind, and the work's next write finds the loss. Work that
    /// fails ends the renewals, so its death counts at the next pass.
    pub(super) async fn renewing<R: Leased, T>(
        &self,
        store: &dyn Store,
        id: &str,
        work: impl Future<Output = Result<T, StoreError>>,
    ) -> Result<T, StoreError> {
        if !self.renews {
            return work.await;
        }
        let own = |renewed: Option<u64>| {
            let execution = self.execution.clone();
            starts::put(store, &self.launch, &Started { execution, renewed })
        };
        own(self.renewal())?;
        let renew = |at: Option<u64>| {
            let renewed = self.update(store, id, |r: &mut R| *r.lease().2 = at);
            for e in [renewed.err(), own(at).err()].into_iter().flatten() {
                eprintln!("the run {id} of roots: renewing its lease: {e}");
            }
        };
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                done = &mut work => {
                    if done.is_err() {
                        renew(None);
                    }
                    return done;
                }
                () = self.clock.sleep(LEASE_RENEW) => renew(self.renewal()),
            }
        }
    }
}

/// Whether the renewal `at` still counts at `now`.
pub(super) fn fresh(now: Duration, at: Option<u64>) -> bool {
    at.is_some_and(|at| now < Duration::from_secs(at) + LEASE_LIVENESS)
}

/// What the records of a run say of its last start.
pub(super) struct Start<'a> {
    /// The execution holding its lease, else the one its start returned.
    pub execution: Option<&'a str>,
    /// The process that launched it, and its launch key.
    pub launcher: &'a str,
    pub key: &'a str,
    /// Since when its launcher, its request answered by an error, waits for
    /// no answer.
    pub unanswered: Option<u64>,
    /// The last renewal of its lease.
    pub renewed: Option<u64>,
}

impl Ops {
    /// Whether `start` is dead: its last renewal is past the window and its
    /// execution not alive. With no execution recorded, the launch key tells
    /// the execution, whatever became of the launcher: a request may be
    /// dropped by a process that lives on. With none known the launcher is
    /// waited for, and dead at its death; or, when it waits for no answer
    /// itself, [`LEASE_LIVENESS`] after the answer lost.
    pub(super) async fn start_dead(&self, start: &Start<'_>) -> Result<bool, OpError> {
        let gone = |e: anyhow::Error| unavailable(format!("{e:#}"));
        let now = self.clock.now();
        if fresh(now, start.renewed) {
            return Ok(false);
        }
        let executor = &*self.executor;
        let id = if let Some(id) = start.execution {
            id.to_owned()
        } else {
            // asked before the key: a launcher dead now launches nothing
            // after the look
            let waits =
                start.unanswered.is_none() && executor.alive(start.launcher).await.map_err(gone)?;
            match executor.launched(start.key).await.map_err(gone)? {
                Launch::Execution(id) => id,
                Launch::NotBegun | Launch::Lost => {
                    return Ok(!waits && !fresh(now, start.unanswered));
                }
            }
        };
        Ok(!executor.alive(&id).await.map_err(gone)?)
    }
}
