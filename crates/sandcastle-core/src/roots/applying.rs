//! An apply run: the execution that applies one plan set's saved plans
//! (PRD §14), never a new plan.
//!
//! It takes its lease in its own record ([`super::apply::Outcomes`]) only
//! when the set's admission names its launch key and no execution took it
//! under that key yet, and while it lives itself ([`super::lease`]). It
//! finds exactly the binary the plans were made with
//! ([`crate::binaries::Binaries::exact`]), checks the merge commit out with
//! the token it was given alone, and applies the set's roots in
//! `depends_on` order, each from the plan file and the dependency lock file
//! saved for it ([`crate::providers::IacRunner::apply_plan`]) in its own
//! directory: each root's output behind a link to full output of its own,
//! its outcome `applied` or `failed` written on the record before the next
//! begins, a failure not stopping the others. A run found dead by a pass
//! ([`super::publish`]) is not started again.

use std::path::{Path, PathBuf};

use crate::{
    again,
    basis::Basis,
    bundles::IacBinary,
    closure::{Checkout, Fetch},
    faults::fault,
    logs,
    process::ToolFailed,
    providers::PlanRequest,
    store::StoreError,
};

use super::{
    ApplyState, RootRun,
    apply::{Admission, Outcomes, RootApply, apply_read, outcomes_put, outcomes_read},
    lock_key, plan_key,
    run::{RunRecord, run_read, saved_set},
};

impl RootRun {
    /// Runs the apply run of the plan set `set`: `true` once it ended,
    /// `false` when the lease is not this start's or a pass ended the run.
    ///
    /// # Errors
    ///
    /// When the Store fails, or the set's records are missing.
    pub async fn apply(&self, set: &str) -> Result<bool, StoreError> {
        again::reading(self.me.clock.clone(), self.running_apply(set)).await
    }

    async fn running_apply(&self, set: &str) -> Result<bool, StoreError> {
        let missing = |what: &str| StoreError::Io(format!("no {what} of the plan set {set}"));
        let (_, apply) = apply_read(&*self.store, set)?.ok_or_else(|| missing("apply"))?;
        let (admission, start) = (apply.admission, Some(self.me.launch.as_str()));
        if admission.key.as_deref() != start || admission.withdrawn {
            return Ok(false);
        }
        // the lease, taken once: never over this start's own record, which
        // another execution of it or a pass that ended it wrote, nor by an
        // execution reported ended
        loop {
            if !self.me.lives().await? {
                return Ok(false);
            }
            let (generation, found) = outcomes_read(&*self.store, set)?;
            if found.is_some_and(|o| o.key == self.me.launch) {
                return Ok(false);
            }
            let lease = Outcomes {
                key: self.me.launch.clone(),
                execution: Some(self.me.execution.clone()),
                renewed: self.me.renewal(),
                roots: (admission.roots.iter())
                    .map(|r| RootApply::new(r, ApplyState::Pending))
                    .collect(),
                ended: false,
            };
            if outcomes_put(&*self.store, set, &lease, generation)? {
                break;
            }
        }
        (self.me)
            .renewing::<Outcomes, _>(&*self.store, set, self.applies(&admission))
            .await
    }

    /// Applies the roots of `admission`, whose run's lease it holds: `false`
    /// once it holds it no more, and nothing is applied or kept from then on.
    async fn applies(&self, admission: &Admission) -> Result<bool, StoreError> {
        let set = admission.set.as_str();
        let missing = |what: &str| StoreError::Io(format!("no {what} of the plan set {set}"));
        let (_, run) = run_read(&*self.store, set)?.ok_or_else(|| missing("root run"))?;
        let saved = saved_set(&*self.store, set)?.ok_or_else(|| missing("saved plans"))?;
        let dir = self.work.join(format!("roots-apply-{set}"));
        let ready = self.applying(&run, saved.binary.as_ref(), &dir).await;
        let admitted = (run.plan.iter()).filter(|r| admission.roots.contains(&r.name));
        for (i, root) in admitted.enumerate() {
            if i > 0 {
                fault!(self.faults, "between-root-applies");
            }
            if !self.mark(set, &root.name, ApplyState::Applying, None)? {
                return Ok(false);
            }
            let output = match &ready {
                Ok((checkout, binary, iac)) => {
                    let request = PlanRequest {
                        repo: root.repo.clone(),
                        root: root.name.clone(),
                        binary: binary.clone(),
                        iac: iac.clone(),
                        tree: checkout.clone(),
                        dir: checkout.join(&root.path),
                        out: dir.join("plans").join(&root.name),
                        lock: dir.join("locks").join(&root.name),
                        work: dir.join("roots").join(&root.name),
                    };
                    self.apply_root(set, saved.attempt, &root.name, &request)
                        .await?
                }
                Err(e) => Err(e.clone()),
            };
            let (state, output) = match output {
                Ok(output) => (ApplyState::Applied, output),
                Err(output) => (ApplyState::Failed, output),
            };
            if !self.me.leads::<Outcomes>(&*self.store, set)? {
                return Ok(false);
            }
            let name = format!("{}apply-{set}", logs::ROOTS);
            let mut link = logs::keep(&*self.store, &name, i as u64 + 1, &output)?;
            logs::under(&self.settings.public_url, &mut link);
            let shown = (logs::excerpt(&output), link);
            if !self.mark(set, &root.name, state, Some(&shown))? {
                return Ok(false);
            }
        }
        self.end(set)
    }

    /// One root's apply from the bytes saved for it: its output, `Err`
    /// when it failed.
    async fn apply_root(
        &self,
        set: &str,
        attempt: u64,
        root: &str,
        request: &PlanRequest,
    ) -> Result<Result<String, String>, StoreError> {
        // exactly the files of the attempt that saved the set
        let plan = self.store.get(&plan_key(set, attempt, root))?;
        let Some(plan) = plan else {
            return Ok(Err(format!(
                "no plan of {root} is saved in the plan set {set}\n"
            )));
        };
        let lock = self.store.get(&lock_key(set, attempt, root))?;
        let written = write(&request.out, &plan.value)
            .and_then(|()| lock.map_or(Ok(()), |lock| write(&request.lock, &lock.value)));
        if let Err(e) = written {
            return Ok(Err(format!("writing the saved plan of {root}: {e}\n")));
        }
        Ok(match self.iac.apply_plan(request).await {
            Ok(logged) => Ok(logged.output),
            Err(e) => Err(e
                .downcast_ref::<ToolFailed>()
                .map_or_else(|| format!("{e:#}\n"), |f| format!("{}{f}\n", f.output))),
        })
    }

    /// The checkout of the merge commit and exactly the binary of the plans
    /// (its path and which it is), or why there is none.
    async fn applying(
        &self,
        run: &RunRecord,
        binary: Option<&IacBinary>,
        dir: &Path,
    ) -> Result<(PathBuf, String, String), String> {
        let binary = binary.ok_or("the plan set records no binary")?;
        let resolved = self.binaries.exact(&run.id, binary).await;
        let resolved = resolved.map_err(|e| format!("the binary of the plans: {e:#}"))?;
        let repo = Basis::parse(&run.basis).map_err(|e| e.message)?.repo;
        let fetch = Fetch {
            github: &*self.github,
            dir: dir.join("checkout"),
        };
        let checkout = fetch.checkout(&repo, &run.merge).await;
        let checkout = checkout.map_err(|e| format!("checking out the merge commit: {e:#}"))?;
        let checkout = checkout
            .ok_or_else(|| format!("the merge commit {} is no commit of {repo}", run.merge))?;
        Ok((
            checkout,
            resolved.path.display().to_string(),
            binary.binary.clone(),
        ))
    }

    /// Writes `root`'s `state` (and its output's excerpt and link) on the
    /// run's record while this execution holds it: `false` when it does
    /// not (a pass ended the run).
    fn mark(
        &self,
        set: &str,
        root: &str,
        state: ApplyState,
        output: Option<&(String, String)>,
    ) -> Result<bool, StoreError> {
        self.update(set, |apply| {
            for r in apply.roots.iter_mut().filter(|r| r.root == root) {
                r.state = state;
                if let Some((excerpt, link)) = output {
                    (r.excerpt, r.link) = (excerpt.clone(), link.clone());
                }
            }
        })
    }

    /// Ends the run on its record, its lease released.
    fn end(&self, set: &str) -> Result<bool, StoreError> {
        self.update(set, |apply| apply.ended = true)
    }

    /// Writes `change` on the run's record while this execution holds it.
    fn update(&self, set: &str, change: impl Fn(&mut Outcomes)) -> Result<bool, StoreError> {
        self.me.update(&*self.store, set, change)
    }
}

fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, bytes)
}
