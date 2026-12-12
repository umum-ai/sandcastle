//! The runs of approved PRs' roots, claimed and started by a pass of
//! `serve` or `sandcastle reconcile`.
//!
//! Once a PR's current approval has its merge commit, a pass claims the
//! root run of its first plan set (every selected root with no selected
//! upstream root); once a selected root's upstream roots are all applied,
//! the root run of a set of its own; and the apply run of each set an
//! approver applied. Each claim is a write of the run's record conditional
//! on the generation read, so a second pass, concurrent or later, claims
//! none and starts none. Right before it claims each apply run and each
//! plan of a dependent root (after every wait before it: the token, the
//! start before), and on each pass once the PR has sets, the pass reads the
//! PR's live head, base branch and base commit:
//! a head other than the recorded one starts nothing (its delivery voids
//! the id); a moved base takes the selection again on the new base, the old
//! id and its sets void. Each run gets the token of a root run: it reads
//! the contents of the PR's repository alone. A root run that dies before
//! it saved its set is started again ([`super::recovery`]); an apply run
//! that dies never is.

use crate::{
    basis::Basis,
    config::Root,
    ops::{OpError, Ops},
    store::{Store, StoreError},
};

use super::{
    PlanSet, ROOT_PRS, RootPr,
    admission::{admission_of, stopped},
    advance::due as every_root_applied,
    apply::{Admission, admission_put, apply_read},
    event::unavailable,
    follow::Run,
    lock::{RootLocks, locks_read, reopened, waits},
    read,
    recovery::Recovery,
    run::{RunRecord, run_put, run_read, set_id, upstream_applied},
};

/// A plan set due: its id, its roots, how many admissions had taken each,
/// and whether sets came before it.
pub(super) type Due = (String, Vec<Root>, Vec<u64>, bool);

/// The plan set of `pr`'s approval on `merge` due now: its id, its roots,
/// how many admissions had taken each ([`RootLocks::taken`]), and whether
/// sets came before it. Due: once every standing set with something to
/// apply has an outcome for each root, the roots in no standing set whose
/// upstream roots are all applied, together (a wave), so that no newer set
/// voids one still waiting for its apply; never a root that waits for
/// another PR's hold, nor one following it ([`waits`]). A set stands
/// unless a newer one voided it before its apply, or it is the last and
/// `stale` (another admission took a root of it since its plan), or it is
/// the last, `open` (no apply of it admitted) and a root it does not hold
/// is ready now (a hold ended, or an unlock released a root of the PR's
/// failed or interrupted apply to be planned again, [`reopened`]): its roots
/// are planned again, with those. A root whose apply stopped so is never due
/// before its own unlock, under whatever approval ([`stopped`]).
pub(super) fn due(
    store: &dyn Store,
    pr: &RootPr,
    approval: &str,
    merge: &str,
    locks: &RootLocks,
) -> Result<Option<Due>, StoreError> {
    let (stale, open) = (stale(store, pr, locks)?, open(store, pr)?);
    let stopped = stopped(store, &pr.basis, locks)?;
    let sets: Vec<&PlanSet> = pr.approved.iter().flat_map(|a| &a.sets).collect();
    let last = sets.len().saturating_sub(1);
    let reopened = reopened(pr, locks);
    let waiting = waits(pr, locks);
    let holds = |s: &PlanSet, name: &str| s.roots.iter().any(|r| r.root == name);
    // a reopened root counts as planned only by a set not applied yet
    let planned_by = |sets: &[&PlanSet], root: &Root| {
        (sets.iter())
            .any(|s| holds(s, &root.name) && (s.apply.is_none() || !reopened.contains(&root.name)))
    };
    let earlier: Vec<&PlanSet> = (sets.iter().take(last))
        .filter(|s| s.apply.is_some() || !s.applicable())
        .copied()
        .collect();
    let ready = |r: &Root| {
        upstream_applied(pr, r)
            && !waiting.contains_key(&r.name)
            && !stopped.contains_key(&r.name)
            && !planned_by(&earlier, r)
    };
    let mut standing = earlier.clone();
    if let Some(s) = sets.last()
        && !stale
        && !(open && (pr.defined.iter()).any(|r| ready(r) && !holds(s, &r.name)))
    {
        standing.push(s);
    }
    let unsettled = |s: &&PlanSet| {
        let view = s.apply.iter().flat_map(|v| &v.roots);
        s.applicable() && (s.apply.is_none() || view.clone().any(|r| r.state.unsettled()))
    };
    if standing.iter().any(unsettled) {
        return Ok(None);
    }
    let roots: Vec<Root> = (pr.defined.iter())
        .filter(|r| ready(r) && !planned_by(&standing, r))
        .cloned()
        .collect();
    if roots.is_empty() {
        return Ok(None);
    }
    let names: Vec<String> = roots.iter().map(|r| r.name.clone()).collect();
    let taken: Vec<u64> = names.iter().map(|n| locks.taken(n)).collect();
    let id = set_id(approval, merge, &names, &taken);
    Ok(Some((id, roots, taken, !sets.is_empty())))
}

/// Whether the last plan set of `pr`'s approval is open: no apply of it
/// admitted (none published, and no admission recorded).
fn open(store: &dyn Store, pr: &RootPr) -> Result<bool, StoreError> {
    let Some(last) = pr.approved.iter().find_map(|a| a.sets.last()) else {
        return Ok(false);
    };
    Ok(last.apply.is_none() && admission_of(store, &last.id)?.is_none())
}

/// Whether the last plan set of `pr`'s approval is stale: not admitted,
/// and a root of it taken by another admission since it was planned.
fn stale(store: &dyn Store, pr: &RootPr, locks: &RootLocks) -> Result<bool, StoreError> {
    let Some(last) = pr.approved.iter().find_map(|a| a.sets.last()) else {
        return Ok(false);
    };
    if last.apply.is_some() || admission_of(store, &last.id)?.is_some() {
        return Ok(false);
    }
    let Some((_, run)) = run_read(store, &last.id)? else {
        return Ok(false);
    };
    let at = |i: usize| run.taken.get(i).copied().unwrap_or(0);
    Ok((run.plan.iter().enumerate()).any(|(i, r)| locks.taken(&r.name) != at(i)))
}

impl Ops {
    /// Publishes what each PR's runs saved and recorded
    /// ([`super::publish`]), then claims and starts the runs due: one line
    /// per thing done. A PR that fails is told on stderr and left to a
    /// later pass.
    ///
    /// # Errors
    ///
    /// When the Store fails to list the PRs' records.
    pub(crate) async fn root_runs(&self, done: &mut Vec<String>) -> Result<(), OpError> {
        for key in self.store.list(ROOT_PRS)? {
            let basis = (self.store.get(&key).ok().flatten())
                .and_then(|r| serde_json::from_slice::<RootPr>(&r.value).ok())
                .and_then(|pr| Basis::parse(&pr.basis).ok());
            let Some(basis) = basis else { continue };
            let steps = [
                self.look_merged(&basis).await,
                self.release_merged(&basis),
                self.publish_plans(&basis).await,
                self.publish_applies(&basis).await,
                self.end_void_applies(&basis).await,
                self.drift_applied(&basis),
                self.advance_base(&basis).await,
                self.hold_waits(&basis).await,
                self.start_runs(&basis).await,
            ];
            for step in steps {
                match step {
                    Ok(lines) => done.extend(lines),
                    Err(e) => eprintln!("the roots of {}#{}: {e}", basis.repo, basis.number),
                }
            }
        }
        Ok(())
    }

    /// Claims and starts the runs of `basis`'s current approval that are
    /// due ([`super::start`]).
    async fn start_runs(&self, basis: &Basis) -> Result<Vec<String>, OpError> {
        let Some((generation, pr)) = read(&*self.store, basis)? else {
            return Ok(Vec::new());
        };
        let approved = pr.approved.as_ref();
        // a merge Sandcastle recorded stays, whatever the base does after
        let current =
            approved.filter(|a| pr.approval.as_deref() == Some(a.id.as_str()) && !a.merged);
        let Some((approval, merge)) = current.and_then(|a| Some((a.id.clone(), a.merge.clone()?)))
        else {
            return Ok(Vec::new());
        };
        // the plan due, a dependent wave's guarded by the live revision
        let (_, locks) = locks_read(&*self.store, &basis.repo)?;
        let (mut plans, mut done) = (Vec::new(), Vec::new());
        if let Some((id, roots, taken, dependent)) =
            due(&*self.store, &pr, &approval, &merge, &locks)?
        {
            // a run claimed already is started again only when dead
            let claimed = match run_read(&*self.store, &id)? {
                None => Some(None),
                Some((g, run)) => match self.recover_plan(g, run).await? {
                    Recovery::Restart(g, run) => Some(Some((g, *run))),
                    Recovery::Failed(line) => {
                        done.push(line);
                        self.roots_reply(basis, &pr).await?;
                        None
                    }
                    Recovery::Nothing => None,
                },
            };
            if let Some(claimed) = claimed {
                plans.push((id, roots, taken, dependent, claimed));
            }
        }
        let mut applies = Vec::new();
        for set in approved.iter().flat_map(|a| &a.sets) {
            if let Some((g, apply)) = admission_of(&*self.store, &set.id)?
                && apply.admission.launcher.is_none()
                && !apply.ended
                && apply.admission.approval == approval
            {
                applies.push((g, apply.admission));
            }
        }
        // once it has sets, or roots waiting for a hold, a moved base is
        // found, also with every root applied
        let watch = approved.is_some_and(|a| !a.sets.is_empty()) || !waits(&pr, &locks).is_empty();
        if plans.is_empty() && applies.is_empty() {
            if watch && let Some(lines) = self.moved(basis, &pr, generation).await? {
                done.extend(lines);
            }
            return Ok(done);
        }
        // the token first, so that a claim always has one to give
        let what = format!("the read token of the root runs of {}", pr.basis);
        let token = self.bounded(&what, self.github.run_token(&basis.repo));
        let token = token.await.map_err(|e| unavailable(format!("{e:#}")))?;
        let mut checked = false;
        // the live revision read again right before each start it guards,
        // after every wait (the token, the start before it)
        for (id, roots, taken, live, claimed) in plans {
            if live {
                if let Some(lines) = self.moved(basis, &pr, generation).await? {
                    done.extend(lines);
                    return Ok(done);
                }
                checked = true;
            }
            done.extend(
                self.start_plan(
                    &pr,
                    (&approval, &merge),
                    (id, roots, taken),
                    claimed,
                    &token,
                )
                .await?,
            );
        }
        for (g, apply) in applies {
            if let Some(lines) = self.moved(basis, &pr, generation).await? {
                done.extend(lines);
                return Ok(done);
            }
            checked = true;
            done.extend(self.start_apply(apply, g, &token).await?);
        }
        if watch
            && !checked
            && let Some(lines) = self.moved(basis, &pr, generation).await?
        {
            done.extend(lines);
        }
        Ok(done)
    }

    /// The PR's live revision against its record at `generation`: `None`
    /// when it is the recorded one and the record was not written since;
    /// else what was done (nothing: a head pushed, the record written; a
    /// moved base's selection taken again).
    pub(super) async fn moved(
        &self,
        basis: &Basis,
        pr: &RootPr,
        generation: u64,
    ) -> Result<Option<Vec<String>>, OpError> {
        let Some((revision, base_sha)) = self.snapshot(basis).await? else {
            return Ok(Some(Vec::new()));
        };
        if revision.head != pr.head {
            // a push whose delivery has not come: it voids the id
            return Ok(Some(Vec::new()));
        }
        if revision.base != pr.base || base_sha != pr.base_sha {
            let merge = pr.approved.as_ref().and_then(|a| a.merge.as_deref());
            if revision.base == pr.base
                && (Some(base_sha.as_str()) == merge || revision.merged)
                && every_root_applied(pr).is_some()
            {
                // every root applied, the base at the merge commit, or the
                // PR merged by hand, is the advance's to judge; with a root
                // outstanding, someone else's move is one like any other
                return Ok(Some(Vec::new()));
            }
            let Some(config) = self.current()? else {
                return Ok(Some(Vec::new()));
            };
            if !self
                .select(&config, basis, &pr.head, Some(generation))
                .await?
            {
                return Ok(Some(Vec::new()));
            }
            let id = pr.approval.as_deref().unwrap_or_default();
            return Ok(Some(vec![format!(
                "{}: its base {} moved to {base_sha}: approval {id} and its plan sets are void, its roots \
                 are selected again",
                pr.basis, revision.base
            )]));
        }
        let now = read(&*self.store, basis)?.map(|(g, _)| g);
        Ok((now != Some(generation)).then(Vec::new))
    }

    /// Claims the root run of the plan set `id` of `roots` and starts it:
    /// a new claim, or (`claimed`, its record read at a generation) a dead
    /// run's next start, an attempt of its own under a new key.
    async fn start_plan(
        &self,
        pr: &RootPr,
        (approval, merge): (&str, &str),
        (id, roots, counts): (String, Vec<Root>, Vec<u64>),
        claimed: Option<(u64, RunRecord)>,
        token: &str,
    ) -> Result<Option<String>, OpError> {
        let key = crate::receipts::new_request_id()?;
        let (generation, run) = match claimed {
            Some((generation, mut run)) => {
                (run.launcher, run.key) = (self.me.clone(), key);
                (run.execution, run.started) = (None, None);
                (run.unanswered, run.renewed, run.fault) = (None, None, None);
                (run.starts, run.attempt) = (run.starts + 1, run.attempt + 1);
                (generation, run)
            }
            None => (
                0,
                RunRecord {
                    id,
                    basis: pr.basis.clone(),
                    approval: approval.into(),
                    head: pr.head.clone(),
                    base: pr.base.clone(),
                    base_sha: pr.base_sha.clone(),
                    merge: merge.into(),
                    plan: roots,
                    taken: counts,
                    launcher: self.me.clone(),
                    key,
                    execution: None,
                    set: None,
                    started: None,
                    unanswered: None,
                    renewed: None,
                    starts: 1,
                    attempt: 1,
                    failed: None,
                    fault: None,
                },
            ),
        };
        if !run_put(&*self.store, &run, generation)? {
            // claimed by another's pass
            if let Some((_, theirs)) = run_read(&*self.store, &run.id)? {
                self.follow(Run::Plan, &run.id, &theirs.key);
            }
            return Ok(None);
        }
        self.follow(Run::Plan, &run.id, &run.key);
        let start = (self.executor).start_root(&run.id, run.attempt, &run.key, token);
        let started = start.await;
        // the run may take its lease meanwhile: read again
        while let Some((g, mut now)) = run_read(&*self.store, &run.id)? {
            if now.key != run.key {
                break;
            }
            match &started {
                Ok(id) => now.started = Some(id.clone()),
                // it may run all the same: a pass settles it
                Err(_) => now.unanswered = Some(self.clock.now().as_secs()),
            }
            if run_put(&*self.store, &now, g)? {
                break;
            }
        }
        let started = started.map_err(|e| unavailable(format!("{e:#}")))?;
        let names: Vec<&str> = run.plan.iter().map(|r| r.name.as_str()).collect();
        Ok(Some(format!(
            "{}: started the root run {started} of the plan set {} ({}, start {} of {}) on the merge \
             commit {merge}",
            run.basis,
            run.id,
            names.join(", "),
            run.starts,
            super::run::STARTS
        )))
    }

    /// Claims the apply run of the admission `apply`, read at
    /// `generation`, starts it and records the execution started.
    async fn start_apply(
        &self,
        mut apply: Admission,
        generation: u64,
        token: &str,
    ) -> Result<Option<String>, OpError> {
        let key = crate::receipts::new_request_id()?;
        (apply.launcher, apply.key) = (Some(self.me.clone()), Some(key.clone()));
        // Mark the launch before the claim can become visible. A Store
        // error can leave the claim behind even if this pass never launches.
        let _launch = self.launching.begin(&key);
        let claimed = admission_put(&*self.store, &apply, generation)?;
        // its one start, also when another's pass claimed it
        self.follow(Run::Apply, &apply.set, &key);
        if !claimed {
            return Ok(None);
        }
        crate::faults::fault!(self.faults, "after-apply-claim");
        let start = self.executor.start_apply(&apply.set, &key, token);
        let started = start.await;
        if let Some((generation, claimed)) = apply_read(&*self.store, &apply.set)? {
            let mut recorded = claimed.admission;
            match &started {
                Ok(id) => recorded.started = Some(id.clone()),
                // it may run all the same: a pass settles it
                Err(_) => recorded.unanswered = Some(self.clock.now().as_secs()),
            }
            // the claim's alone to write from now on
            admission_put(&*self.store, &recorded, generation)?;
        }
        let started = started.map_err(|e| unavailable(format!("{e:#}")))?;
        Ok(Some(format!(
            "{}: started the apply run {started} of the plan set {}",
            apply.basis, apply.set
        )))
    }
}
