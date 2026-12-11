//! The commit point of an apply's admission: the holds of every root of
//! its set, taken in one write ([`super::lock`]); and the admission's
//! record, made from those holds when the admitter stopped after them.

use std::collections::BTreeMap;

use crate::{
    basis::Basis,
    faults::fault,
    ops::{OpError, Ops},
    store::{Store, StoreError},
};

use super::{
    apply::{
        Admission, ApplyRecord, ApplyState, PlanSetApplied, admission_put, apply_read, lost,
        refused,
    },
    lock::{Hold, RootLocks, locks_put, locks_read},
    run::run_read,
};

impl Ops {
    /// Admits `admission`, of the PR `basis` (`shown`), judged: its holds
    /// taken in one write, its commit point, then its record written;
    /// another command's admission found first answers as [`lost`] does.
    pub(super) async fn admit(
        &self,
        basis: &Basis,
        admission: Admission,
        shown: &str,
    ) -> Result<PlanSetApplied, OpError> {
        let (id, request, actor) = (&admission.set, &admission.request, &admission.by);
        if apply_read(&*self.store, id)?.is_some() {
            return lost(&*self.store, id, request, actor, shown);
        }
        fault!(self.faults, "before-root-hold");
        if !hold(&*self.store, basis, &admission)? {
            admission_of(&*self.store, id)?;
            return lost(&*self.store, id, request, actor, shown);
        }
        fault!(self.faults, "after-root-hold");
        if !admission_put(&*self.store, &admission, 0)? {
            // a reader that found the hold wrote the record, and asks for no pass
            self.merge_due.notify_one();
            return lost(&*self.store, id, request, actor, shown);
        }
        fault!(self.faults, "after-apply-admission");
        self.merge_due.notify_one();
        Ok(admission.answer())
    }
}

/// Holds every root of `admission`'s set for its PR, `basis`, in one write
/// of the repository's holds conditional on the generation read: the
/// admission's commit point. `false` when the set holds them already (an
/// admission of it committed, its answer lost). Refused, holding nothing:
/// `root_held` when another PR holds one of them; `void_plan_set` when an
/// admission of another PR took one since the set was planned (its plan is
/// stale: a pass plans it again).
pub(super) fn hold(
    store: &dyn Store,
    basis: &Basis,
    admission: &Admission,
) -> Result<bool, OpError> {
    let run = run_read(store, &admission.set)?.map(|(_, r)| r);
    let planned_at = |root: &str| {
        let run = run.as_ref();
        let at = run.and_then(|r| r.plan.iter().position(|p| p.name == root));
        at.and_then(|i| run?.taken.get(i).copied()).unwrap_or(0)
    };
    loop {
        let (generation, mut locks) = locks_read(store, &basis.repo)?;
        let roots = admission.roots.iter().map(String::as_str);
        if roots
            .clone()
            .all(|r| locks.hold(r).is_some_and(|h| h.set == admission.set))
        {
            return Ok(false);
        }
        for root in roots.clone() {
            if let Some(other) = locks.other(root, &admission.basis) {
                return Err(refused(
                    "root_held",
                    format!(
                        "the root `{root}` of {} is held by {}, whose apply of it was admitted: nothing is \
                         applied until its merge is recorded or an approver unlocks it",
                        basis.repo, other.pr
                    ),
                ));
            }
        }
        for root in roots.clone() {
            if locks.taken(root) != planned_at(root) {
                return Err(refused(
                    "void_plan_set",
                    format!(
                        "the plan set {} is void: another pull request applied `{root}` since it was \
                         planned; a pass plans it again",
                        admission.set
                    ),
                ));
            }
        }
        for root in roots {
            let lock = locks.roots.entry(root.to_owned()).or_default();
            lock.taken += 1;
            lock.hold = Some(Hold {
                pr: admission.basis.clone(),
                set: admission.set.clone(),
                approval: admission.approval.clone(),
                roots: admission.roots.clone(),
                request: admission.request.clone(),
                by: admission.by.clone(),
                at: admission.at.clone(),
            });
        }
        if locks_put(store, &basis.repo, &locks, generation)? {
            return Ok(true);
        }
    }
}

/// The admission of the plan set `set` and its generation, if one was
/// committed: its record, made from the holds that committed it when the
/// admitter stopped before writing it (the test fault point
/// `after-root-hold`).
///
/// # Errors
///
/// When the Store fails or a record does not parse.
pub(super) fn admission_of(
    store: &dyn Store,
    set: &str,
) -> Result<Option<(u64, ApplyRecord)>, StoreError> {
    if let Some(found) = apply_read(store, set)? {
        return Ok(Some(found));
    }
    let Some((_, run)) = run_read(store, set)? else {
        return Ok(None);
    };
    let repo = run
        .basis
        .split_once('#')
        .map_or(run.basis.as_str(), |(r, _)| r);
    let (_, locks) = locks_read(store, repo)?;
    let Some(hold) = (locks.roots.values()).find_map(|l| l.hold.as_ref().filter(|h| h.set == set))
    else {
        return Ok(None);
    };
    // from the hold alone, which the service wrote
    let admission = Admission {
        set: set.into(),
        basis: hold.pr.clone(),
        approval: hold.approval.clone(),
        roots: hold.roots.clone(),
        by: hold.by.clone(),
        at: hold.at.clone(),
        request: hold.request.clone(),
        launcher: None,
        key: None,
        started: None,
        unanswered: None,
        withdrawn: false,
    };
    admission_put(store, &admission, 0)?;
    apply_read(store, set)
}

/// The roots the PR `pr` (`owner/repo#N`) holds whose apply, the one that
/// took the hold, failed or was interrupted, each with that apply's plan
/// set and its state: none is planned again, whatever its approval is now,
/// until an approver unlocks it.
///
/// # Errors
///
/// When the Store fails or a record does not parse.
pub(super) fn stopped(
    store: &dyn Store,
    pr: &str,
    locks: &RootLocks,
) -> Result<BTreeMap<String, (String, ApplyState)>, StoreError> {
    let mut found = BTreeMap::new();
    for (root, lock) in &locks.roots {
        let Some(hold) = lock.hold.as_ref().filter(|h| h.pr == pr) else {
            continue;
        };
        if let Some((_, apply)) = admission_of(store, &hold.set)?
            && let Some(r) = (apply.roots.iter()).find(|r| r.root == *root && r.state.stopped())
        {
            found.insert(root.clone(), (hold.set.clone(), r.state));
        }
    }
    Ok(found)
}
