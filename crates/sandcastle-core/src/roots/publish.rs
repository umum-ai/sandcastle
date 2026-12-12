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
};

use super::{
    ApplyState, PlanSet, RootPr,
    admission::admission_of,
    apply::{
        Admission, ApplyRecord, Outcomes, admission_put, admission_read, apply_read, outcomes_put,
        outcomes_read,
    },
    follow::Run,
    lease::Start,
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
            // what the run says of it but its plans is the service's to say
            new.extend(saved_set(&*self.store, &id)?.map(|saved| PlanSet {
                id: id.clone(),
                approval: approval.clone(),
                merge: merge.clone(),
                apply: None,
                ..saved
            }));
            if new.is_empty() && run.failed.is_none() && run.starts > 0 {
                self.follow(Run::Plan, &id, &run.key);
            }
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
                && pr.approval.as_ref() != Some(&apply.admission.approval)
            {
                done.extend(if apply.admission.launcher.is_some() {
                    self.interrupted(apply.admission).await?
                } else {
                    self.withdraw(apply, g)?
                });
            }
        }
        if !done.is_empty() {
            self.roots_reply(basis, &pr).await?;
        }
        done.extend(self.late_outcomes(basis).await?);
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
            if let Some((_, apply)) = apply_read(&*self.store, &set.id)?
                && apply.admission.launcher.is_some()
                && !apply.ended
            {
                done.extend(self.interrupted(apply.admission).await?);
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

    /// Ends the apply of `admission` when its run is dead: every root
    /// without an outcome reads `interrupted`. Leave a launch in flight alone.
    async fn interrupted(&self, admission: Admission) -> Result<Option<String>, OpError> {
        let key = admission.key.clone().unwrap_or_default();
        self.follow(Run::Apply, &admission.set, &key);
        // judged on the very record the end is written over: a lease taken
        // or renewed, or an outcome recorded, meanwhile moves the generation
        let (generation, recorded) = outcomes_read(&*self.store, &admission.set)?;
        let now = ApplyRecord::new(admission, recorded);
        if now.ended || !self.apply_dead(&now).await? {
            return Ok(None);
        }
        let mut end = Outcomes {
            key,
            execution: now.execution.clone(),
            renewed: now.renewed,
            roots: now.roots.clone(),
            ended: true,
        };
        for root in end.roots.iter_mut().filter(|r| r.state.unsettled()) {
            root.state = ApplyState::Interrupted;
        }
        let ended_now = outcomes_put(&*self.store, &now.admission.set, &end, generation)?;
        Ok(ended_now.then(|| ended(&now)))
    }

    /// Whether the claimed run of `apply` is dead ([`Ops::start_dead`]).
    pub(super) async fn apply_dead(&self, apply: &ApplyRecord) -> Result<bool, OpError> {
        let admission = &apply.admission;
        let key = admission.key.as_deref().unwrap_or_default();
        let execution = apply.execution.as_deref().or(admission.started.as_deref());
        let mut launcher = admission.launcher.as_deref();
        if execution.is_none()
            && admission.unanswered.is_none()
            && launcher == Some(&self.me)
            && !self.launching.contains(key)
        {
            // This process is alive but its launch future is gone. It may
            // have recorded an execution or a launch error since our read.
            let latest = admission_read(&*self.store, &admission.set)?;
            if latest.as_ref().map(|(_, a)| a) != Some(admission) {
                return Ok(false);
            }
            // Still look up the key: the executor may have started work.
            launcher = None;
        }
        self.start_dead(&Start {
            execution,
            launcher,
            key,
            unanswered: admission.unanswered,
            renewed: apply.renewed,
        })
        .await
    }

    /// Ends `apply`, whose run no pass claimed, on its admission read at
    /// `generation`: no pass claims it any more.
    fn withdraw(&self, mut apply: ApplyRecord, generation: u64) -> Result<Option<String>, OpError> {
        apply.admission.withdrawn = true;
        let withdrawn = admission_put(&*self.store, &apply.admission, generation)?;
        Ok(withdrawn.then(|| ended(&apply)))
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

fn ended(apply: &ApplyRecord) -> String {
    format!(
        "{}: the apply run of the plan set {} ended with no outcome for some of its roots: they wait for an approver",
        apply.admission.basis, apply.admission.set
    )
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
