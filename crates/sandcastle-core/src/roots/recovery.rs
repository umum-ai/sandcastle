//! The recovery of a dead root run ([`super::run`]): one that died before
//! it saved its plan set is started again by a later pass, under a new key
//! and as an attempt of its own, at most [`STARTS`] starts in all; after
//! the last its roots read failed with that cause, until an approval of the
//! PR's current id again starts it afresh (a push makes a new id, and new
//! runs). One that died after it saved its set is published as any
//! ([`super::publish`]), with no other start. A dead apply run is never
//! started again.

use crate::{
    ops::{OpError, Ops},
    providers::Launch,
    store::{Store, StoreError},
};

use super::{
    RootPr,
    event::unavailable,
    lock::locks_read,
    run::{RunRecord, STARTS, run_put, run_read, saved_set},
    start::due,
};

/// What a pass does of a root run claimed already.
pub(super) enum Recovery {
    /// Nothing: alive, saved, given up, or its start under way.
    Nothing,
    /// Start it again: its record, read at the generation.
    Restart(u64, Box<RunRecord>),
    /// It gave up now: its roots read failed.
    Failed(String),
}

impl Ops {
    /// What a pass does of `run`, read at `generation`: dead before it
    /// saved its set, it is started again while it has starts left, else
    /// recorded failed.
    pub(super) async fn recover_plan(
        &self,
        generation: u64,
        mut run: RunRecord,
    ) -> Result<Recovery, OpError> {
        if run.set.is_some() || run.failed.is_some() || saved_set(&*self.store, &run.id)?.is_some()
        {
            return Ok(Recovery::Nothing);
        }
        // started afresh by an approval: due at once
        if run.starts == 0 {
            return Ok(Recovery::Restart(generation, Box::new(run)));
        }
        if !self.plan_dead(&run).await? {
            return Ok(Recovery::Nothing);
        }
        if run.starts < STARTS {
            return Ok(Recovery::Restart(generation, Box::new(run)));
        }
        run.failed = Some(format!(
            "its root run died before it saved the plan set {} on each of its {STARTS} starts",
            run.id
        ));
        if !run_put(&*self.store, &run, generation)? {
            return Ok(Recovery::Nothing);
        }
        Ok(Recovery::Failed(format!(
            "{}: the root run of the plan set {} died on each of its {STARTS} starts: its roots read failed",
            run.basis, run.id
        )))
    }

    /// Whether `run`'s last start is dead ([`Ops::start_dead`]): the
    /// lease's execution, or the one its start returned.
    pub(super) async fn plan_dead(&self, run: &RunRecord) -> Result<bool, OpError> {
        let id = run.execution.clone().or_else(|| run.started.clone());
        self.start_dead(id, &run.launcher, &run.key).await
    }

    /// Whether the start `key` of `launcher` is dead: its execution `id`
    /// not alive; with none recorded, the launcher dead and its key launched
    /// nothing alive.
    pub(super) async fn start_dead(
        &self,
        mut id: Option<String>,
        launcher: &str,
        key: &str,
    ) -> Result<bool, OpError> {
        let gone = |e: anyhow::Error| unavailable(format!("{e:#}"));
        if id.is_none() {
            if self.executor.alive(launcher).await.map_err(gone)? {
                return Ok(false);
            }
            if let Launch::Execution(started) = self.executor.launched(key).await.map_err(gone)? {
                id = Some(started);
            }
        }
        Ok(match id {
            Some(id) => !self.executor.alive(&id).await.map_err(gone)?,
            None => true,
        })
    }
}

/// The root run of `pr`'s current approval due now, when it gave up, and
/// its generation.
///
/// # Errors
///
/// When the Store fails or a record does not parse.
pub(super) fn failed_run(
    store: &dyn Store,
    pr: &RootPr,
) -> Result<Option<(u64, RunRecord)>, StoreError> {
    let Some(a) = pr.approved.as_ref() else {
        return Ok(None);
    };
    let Some(merge) = a
        .merge
        .as_deref()
        .filter(|_| pr.approval.as_ref() == Some(&a.id))
    else {
        return Ok(None);
    };
    let repo = pr
        .basis
        .split_once('#')
        .map_or(pr.basis.as_str(), |(r, _)| r);
    let (_, locks) = locks_read(store, repo)?;
    let Some((id, ..)) = due(store, pr, &a.id, merge, &locks)? else {
        return Ok(None);
    };
    Ok(run_read(store, &id)?.filter(|(_, r)| r.failed.is_some()))
}

/// Starts `pr`'s run that gave up afresh: its starts counted from none,
/// due to the next pass. Whether one was.
///
/// # Errors
///
/// When the Store fails.
pub(super) fn afresh(store: &dyn Store, pr: &RootPr) -> Result<bool, StoreError> {
    let Some((generation, mut run)) = failed_run(store, pr)? else {
        return Ok(false);
    };
    (run.starts, run.failed) = (0, None);
    run_put(store, &run, generation)
}
