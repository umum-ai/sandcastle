//! What the runs of a PR's roots saved and recorded, put on the PR's record
//! and its reply by a pass of `serve` or `sandcastle reconcile`.
//!
//! A root run saves its set and ends, an apply run records each root's
//! outcome on its apply's record: neither can read the PR, with a token
//! that reads contents alone. The pass, on the App's side, reads the PR's
//! live head, and puts what changed on the PR's record only while that
//! head and the approval are still the PR's current ones. A head pushed
//! whose delivery has not come yet publishes nothing: its delivery voids
//! the approval, and what the runs saved stays in the Store, shown nowhere.
//!
//! Before it publishes the applies, the pass asks the `Executor` whether
//! each apply run not ended still lives: one it reports dead (as `alive`
//! reports an execution that exited) is ended there, every root of it
//! without an outcome `interrupted`, and no pass starts it again.

use crate::{
    basis::Basis,
    ops::{OpError, Ops},
    providers::Launch,
};

use super::{
    ApplyState, RootPr,
    admission::admission_of,
    apply::{ApplyRecord, apply_put, apply_read},
    lock::locks_read,
    put, read,
    run::{run_read, saved_set},
    start::due,
};

impl Ops {
    /// Puts each plan set its approval's root runs saved and its record
    /// does not hold on `basis`'s record, and makes its reply show them,
    /// when the PR is still the one the runs planned: a line each then.
    pub(super) async fn publish_plans(&self, basis: &Basis) -> Result<Vec<String>, OpError> {
        let Some((generation, mut pr)) = read(&*self.store, basis)? else {
            return Ok(Vec::new());
        };
        let Some((approval, merge, held)) = current(&pr) else {
            return Ok(Vec::new());
        };
        let mut new = Vec::new();
        let (_, locks) = locks_read(&*self.store, &basis.repo)?;
        if let Some((id, ..)) = due(&*self.store, &pr, &approval, &merge, &locks)?
            && !held.contains(&id)
            // the saved set, also of a run that died right after it saved
            // it, before it ended its record
            && let Some((_, run)) = run_read(&*self.store, &id)?
            && run.head == pr.head
            && run.merge == merge
        {
            new.extend(saved_set(&*self.store, &id)?);
        }
        if new.is_empty() || !self.live_head(basis, &pr).await? {
            return Ok(Vec::new());
        }
        let lines = (new.iter())
            .map(|set| format!("{}: published the plan set {}", pr.basis, set.id))
            .collect();
        pr.approved.as_mut().expect("current").sets.extend(new);
        self.write(basis, &pr, generation, lines).await
    }

    /// Ends each apply of a set that holds a root of `basis` but is of no
    /// current approval of it (a push or a moved base voided it): one whose
    /// run is dead, or never started (no pass starts it any more). Its
    /// roots without an outcome read `interrupted` and stay held until an
    /// approver unlocks them: a line each.
    pub(super) async fn end_void_applies(&self, basis: &Basis) -> Result<Vec<String>, OpError> {
        let mut done = Vec::new();
        let Some((_, pr)) = read(&*self.store, basis)? else {
            return Ok(done);
        };
        let (_, locks) = locks_read(&*self.store, &basis.repo)?;
        let sets: std::collections::BTreeSet<&str> = (locks.roots.values())
            .filter_map(|l| l.hold.as_ref().filter(|h| h.pr == pr.basis))
            .map(|h| h.set.as_str())
            .collect();
        for set in sets {
            if let Some((g, apply)) = admission_of(&*self.store, set)?
                && !apply.ended
                && pr.approval.as_ref() != Some(&apply.approval)
            {
                done.extend(if apply.launcher.is_some() {
                    self.interrupted(apply, g).await?
                } else {
                    self.end_interrupted(apply, g)?
                });
            }
        }
        if !done.is_empty() {
            self.roots_reply(basis, &pr).await?;
        }
        Ok(done)
    }

    /// Ends each apply run of `basis`'s sets that the `Executor` reports
    /// dead, then puts each apply whose record changed on the PR's record,
    /// and makes its reply show it, while the PR's head is still the
    /// record's: a line each.
    pub(super) async fn publish_applies(&self, basis: &Basis) -> Result<Vec<String>, OpError> {
        let mut done = Vec::new();
        let Some((_, pr)) = read(&*self.store, basis)? else {
            return Ok(done);
        };
        if current(&pr).is_none() {
            return Ok(done);
        }
        for set in pr.approved.iter().flat_map(|a| &a.sets) {
            if let Some((g, apply)) = apply_read(&*self.store, &set.id)?
                && apply.launcher.is_some()
                && !apply.ended
            {
                done.extend(self.interrupted(apply, g).await?);
            }
        }
        let Some((generation, mut pr)) = read(&*self.store, basis)? else {
            return Ok(done);
        };
        let mut changed = Vec::new();
        for set in pr.approved.iter_mut().flat_map(|a| &mut a.sets) {
            let Some((_, apply)) = apply_read(&*self.store, &set.id)? else {
                continue;
            };
            let view = Some(apply.view());
            if set.apply != view {
                set.apply = view;
                changed.push(format!(
                    "{}: published the apply of the plan set {}",
                    pr.basis, set.id
                ));
            }
        }
        if changed.is_empty() || !self.live_head(basis, &pr).await? {
            return Ok(done);
        }
        done.extend(self.write(basis, &pr, generation, changed).await?);
        Ok(done)
    }

    /// Ends `apply`, read at `generation`, when its run is dead: every root
    /// without an outcome reads `interrupted`. A run whose start is under
    /// way (its launcher alive, its execution not recorded yet) is left.
    async fn interrupted(
        &self,
        apply: ApplyRecord,
        generation: u64,
    ) -> Result<Option<String>, OpError> {
        let mut id = apply.started.clone();
        if id.is_none() {
            let launcher = apply.launcher.as_deref().unwrap_or_default();
            if self.executor.alive(launcher).await.map_err(|e| gone(&e))? {
                return Ok(None);
            }
            let key = apply.key.as_deref().unwrap_or_default();
            if let Launch::Execution(started) =
                self.executor.launched(key).await.map_err(|e| gone(&e))?
            {
                id = Some(started);
            }
        }
        if let Some(id) = &id
            && self.executor.alive(id).await.map_err(|e| gone(&e))?
        {
            return Ok(None);
        }
        self.end_interrupted(apply, generation)
    }

    /// Ends `apply`, read at `generation`: each root without an outcome
    /// reads `interrupted`.
    fn end_interrupted(
        &self,
        mut apply: ApplyRecord,
        generation: u64,
    ) -> Result<Option<String>, OpError> {
        for root in &mut apply.roots {
            if matches!(root.state, ApplyState::Pending | ApplyState::Applying) {
                root.state = ApplyState::Interrupted;
            }
        }
        apply.ended = true;
        if !apply_put(&*self.store, &apply, generation)? {
            return Ok(None);
        }
        Ok(Some(format!(
            "{}: the apply run of the plan set {} ended with no outcome for some of its roots: they wait for an approver",
            apply.basis, apply.set
        )))
    }

    /// Whether `basis`'s head on GitHub is `pr`'s.
    async fn live_head(&self, basis: &Basis, pr: &RootPr) -> Result<bool, OpError> {
        let live = self.snapshot(basis).await?;
        Ok(live.is_some_and(|(revision, _)| revision.head == pr.head))
    }

    /// Writes `pr` if its record is still at `generation`, then its reply:
    /// `lines` when written, else none.
    async fn write(
        &self,
        basis: &Basis,
        pr: &RootPr,
        generation: u64,
        lines: Vec<String>,
    ) -> Result<Vec<String>, OpError> {
        if !put(&*self.store, basis, pr, generation)? {
            return Ok(Vec::new());
        }
        self.roots_reply(basis, pr).await?;
        Ok(lines)
    }
}

/// `pr`'s current approval with its merge commit: its id, the merge commit
/// and the ids of the sets its record holds.
fn current(pr: &RootPr) -> Option<(String, String, Vec<String>)> {
    let approved = pr.approved.as_ref()?;
    if pr.approval.as_deref() != Some(approved.id.as_str()) {
        return None;
    }
    let held = approved.sets.iter().map(|s| s.id.clone()).collect();
    Some((approved.id.clone(), approved.merge.clone()?, held))
}

fn gone(e: &anyhow::Error) -> OpError {
    super::event::unavailable(format!("{e:#}"))
}
