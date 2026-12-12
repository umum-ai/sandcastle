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
//! What the Store did not do, or did not say, ends a plan run as a crash,
//! its successor left to a pass; an apply run and a drift run, which nothing
//! starts again, ask again ([`crate::again::stored_on`]), and each write finds
//! the one it made when only its answer was lost.
//!
//! A start whose launcher got an error has no known end: the launcher notes
//! when ([`Start::unanswered`]) and a pass settles it by its launch key.

use std::{
    future::ready,
    ops::ControlFlow::{Break, Continue},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use crate::{
    again,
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
#[derive(Clone)]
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
pub(super) trait Leased: Clone + PartialEq + Send + 'static {
    /// The record of the run `id` and its generation.
    fn read(store: &dyn Store, id: &str) -> Result<Option<(u64, Self)>, StoreError>;
    /// Whether the start in it counts, where another record says so.
    fn admitted(&self, _store: &dyn Store, _id: &str) -> Result<bool, StoreError> {
        Ok(true)
    }
    /// Writes it if the record is still at `generation`.
    fn put(&self, store: &dyn Store, id: &str, generation: u64) -> Result<bool, StoreError>;
    /// The launch key of its start, the execution holding its lease and
    /// when that renewed it last.
    fn lease(&mut self) -> (&str, &mut Option<String>, &mut Option<u64>);
    /// Whether its run has no end yet.
    fn open(&self) -> bool;
    /// Notes the fault of the Store its start ended on, where a later start
    /// or its end may tell it.
    fn crashed(&mut self, _fault: &StoreError) {}
}

/// The record of the run `id` whose start counts, and its generation; `what`
/// asks for it. It is read again before each repeat of whether it counts.
async fn found<R: Leased>(
    what: &str,
    store: &dyn Store,
    id: &str,
) -> Result<Option<(u64, R)>, StoreError> {
    let before = || async {
        let found = again::stored(what, || ready(R::read(store, id))).await?;
        Ok(found.map_or(Break(None), Continue))
    };
    let counts = |(generation, record): (u64, R)| {
        let admitted = record.admitted(store, id);
        admitted.map(|admitted| Some(admitted.then_some((generation, record))))
    };
    again::stored_on(what, before, |found| ready(counts(found))).await
}

impl Holder {
    /// The renewal of a lease now; none where none is renewed.
    fn renewal(&self) -> Option<u64> {
        self.renews.then(|| self.clock.now().as_secs())
    }

    /// Whether the `Executor` says that this execution lives.
    async fn lives(&self) -> Result<bool, StoreError> {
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
        let taken = self.take_in(store, id, || R::read(store, id)).await;
        if let Err(e) = &taken {
            self.crashed::<R>(store, id, e);
        }
        taken
    }

    /// [`Holder::take`] in the record `find` gives with its generation, one
    /// not written yet included.
    ///
    /// Each attempt asks anew whether this execution lives: an answer from
    /// before a pause is worth nothing. A lease already held by this very
    /// execution is its own only once an attempt of it met a fault: its
    /// launch key alone proves nothing, another container has it too.
    pub(super) async fn take_in<R: Leased>(
        &self,
        store: &dyn Store,
        id: &str,
        find: impl Fn() -> Result<Option<(u64, R)>, StoreError> + Send + Sync,
    ) -> Result<Option<R>, StoreError> {
        let wrote = AtomicBool::new(false);
        let what = format!("taking the lease of the run {id}");
        let before = || async {
            let found = || ready(find());
            let Some((generation, mut record)) = again::stored(&what, found).await? else {
                return Ok(Break(None));
            };
            let open = record.open();
            let (key, execution, _) = record.lease();
            if !open || key != self.launch {
                return Ok(Break(None));
            }
            if let Some(holder) = execution {
                let mine = *holder == self.execution && wrote.load(Ordering::Relaxed);
                return Ok(Break(mine.then_some(record)));
            }
            // a question to the `Executor`, repeated by its own rule
            if !self.lives().await? {
                return Ok(Break(None));
            }
            let (_, execution, renewed) = record.lease();
            (*execution, *renewed) = (Some(self.execution.clone()), self.renewal());
            Ok(Continue((generation, record)))
        };
        let take = |(generation, record): (u64, R)| {
            wrote.store(true, Ordering::Relaxed);
            // again when another write came first: its launcher's, recording
            // this start
            let taken = record.put(store, id, generation);
            taken.map(|taken| taken.then_some(Some(record)))
        };
        again::stored_on(&what, before, |on| ready(take(on))).await
    }

    fn holds(&self, record: &mut impl Leased) -> bool {
        let open = record.open();
        let (key, execution, _) = record.lease();
        open && key == self.launch && execution.as_ref() == Some(&self.execution)
    }

    /// Whether this execution still holds the lease of the run `id`.
    pub(super) async fn leads<R: Leased>(
        &self,
        store: &dyn Store,
        id: &str,
    ) -> Result<bool, StoreError> {
        let what = format!("reading who holds the lease of the run {id}");
        let record = found::<R>(&what, store, id).await?;
        Ok(record.is_some_and(|(_, mut record)| self.holds(&mut record)))
    }

    /// Writes `change` on the record of the run `id` while this execution
    /// holds its lease: `false` when it holds it no more.
    pub(super) async fn update<R: Leased>(
        &self,
        store: &dyn Store,
        id: &str,
        change: impl Fn(&mut R) + Send + Sync,
    ) -> Result<bool, StoreError> {
        // what an earlier attempt wrote whose answer was a fault: found on
        // the record, that write was made
        let lost = Mutex::new(None::<R>);
        let lost = || lost.lock().unwrap_or_else(PoisonError::into_inner);
        let what = format!("writing the record of the run {id}");
        let before = || async {
            let Some((generation, mut record)) = found::<R>(&what, store, id).await? else {
                return Ok(Break(false));
            };
            let unanswered = lost().take();
            if let Some(mut wrote) = unanswered {
                // renewed meanwhile, at most
                *wrote.lease().2 = *record.lease().2;
                if wrote == record {
                    return Ok(Break(true));
                }
            }
            if !self.holds(&mut record) {
                return Ok(Break(false));
            }
            change(&mut record);
            Ok(Continue((generation, record)))
        };
        let write = |(generation, record): (u64, R)| {
            let put = record.put(store, id, generation);
            if put.is_err() {
                *lost() = Some(record);
            }
            // the record read again when another write came first
            put.map(|put| put.then_some(true))
        };
        again::stored_on(&what, before, |on| ready(write(on))).await
    }

    /// Runs `work`, the lease of the run `id` and the record of this start
    /// renewed meanwhile, in a task of their own, so that a call to the
    /// Store that blocks the work, or is asked again, holds no renewal up. A
    /// lease lost stops nothing here: a tool cut short would leave its
    /// state's lock behind, and the work's next write finds the loss. Work
    /// that fails ends the renewals, so its death counts at the next pass.
    pub(super) async fn renewing<R: Leased, T>(
        &self,
        store: &Arc<dyn Store>,
        id: &str,
        work: impl Future<Output = Result<T, StoreError>>,
    ) -> Result<T, StoreError> {
        let mut renewals = JoinSet::new();
        if self.renews {
            let (me, store, id) = (self.clone(), store.clone(), id.to_owned());
            renewals.spawn(async move {
                loop {
                    me.clock.sleep(LEASE_RENEW).await;
                    me.renew::<R>(&*store, &id).await;
                }
            });
        }
        let working = async {
            if self.renews {
                // before the first tool: by it another run judges its lock
                let what = "writing the record of this start";
                let before = || async {
                    let read = || ready(starts::generation(&**store, &self.launch));
                    Ok(Continue(again::stored(what, read).await?))
                };
                let own = |at| ready(self.started(&**store, self.renewal(), at).map(Some));
                again::stored_on(what, before, own).await?;
            }
            work.await
        };
        let done = working.await;
        if let Err(e) = &done {
            renewals.shutdown().await;
            self.crashed::<R>(&**store, id, e);
            if self.renews
                && let Err(e) = self.started_anew(&**store, None)
            {
                eprintln!("the run {id} of roots: ending the record of its start: {e}");
            }
        }
        done
    }

    /// Writes the record this start keeps of itself, read at `generation`.
    fn started(
        &self,
        store: &dyn Store,
        renewed: Option<u64>,
        generation: u64,
    ) -> Result<(), StoreError> {
        let execution = self.execution.clone();
        let start = Started { execution, renewed };
        starts::put(store, &self.launch, &start, generation)
    }

    /// [`Holder::started`] on the record as it is now, in one attempt.
    fn started_anew(&self, store: &dyn Store, renewed: Option<u64>) -> Result<(), StoreError> {
        self.started(store, renewed, starts::generation(store, &self.launch)?)
    }

    /// One renewal of both records; one that fails is tried again at the
    /// next.
    async fn renew<R: Leased>(&self, store: &dyn Store, id: &str) {
        let at = self.renewal();
        // one attempt: the renewals' task is not the run's
        let lease = self.update(store, id, |r: &mut R| *r.lease().2 = at).await;
        for e in [lease.err(), self.started_anew(store, at).err()]
            .into_iter()
            .flatten()
        {
            eprintln!("the run {id} of roots: renewing its lease: {e}");
        }
    }

    /// What this start leaves on the record of the run `id` as it ends on
    /// the fault `e`: no renewal any more, and the fault, where the record
    /// keeps one. Best effort: the next pass finds the execution dead.
    pub(super) fn crashed<R: Leased>(&self, store: &dyn Store, id: &str, e: &StoreError) {
        let left = || -> Result<(), StoreError> {
            loop {
                let Some((generation, record)) = R::read(store, id)? else {
                    return Ok(());
                };
                let mut left = record.clone();
                let (open, (key, execution, renewed)) = (record.open(), left.lease());
                // a lease not taken yet is still this start's
                let mine = execution.as_ref().is_none_or(|e| *e == self.execution);
                if !open || key != self.launch || !mine || !record.admitted(store, id)? {
                    return Ok(());
                }
                *renewed = None;
                left.crashed(e);
                if left == record || left.put(store, id, generation)? {
                    return Ok(());
                }
            }
        };
        if let Err(e) = left() {
            eprintln!("the run {id} of roots: recording its end: {e}");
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
    /// The process that may still launch it, if any, and its launch key.
    pub launcher: Option<&'a str>,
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
            let waits = match (start.launcher, start.unanswered) {
                (Some(launcher), None) => executor.alive(launcher).await.map_err(gone)?,
                _ => false,
            };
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
