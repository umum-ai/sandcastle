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
//! ([`super::publish`]) is not started again, so what its Store did not do
//! it asks again itself ([`again::bearing`]). Whether it still holds its
//! lease it asks right before a saved plan is applied, after all that comes
//! before: the user may read `apply interrupted` by then.

use std::{
    future::ready,
    path::{Path, PathBuf},
};

use async_trait::async_trait;

use crate::{
    again,
    basis::Basis,
    bundles::IacBinary,
    closure::{Checkout, Fetch},
    faults::fault,
    logs,
    providers::{PlanRequest, StillLeads},
    store::StoreError,
};

use super::{
    ApplyState, RootRun,
    apply::{Admission, Outcomes, RootApply, admission_read, outcomes_read},
    lock_key,
    plan::tool_error,
    plan_key,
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
        // boxed: deep in its callers' futures
        again::bearing(self.me.clock.clone(), Box::pin(self.running_apply(set))).await
    }

    async fn running_apply(&self, set: &str) -> Result<bool, StoreError> {
        let missing = |what: &str| StoreError::Io(format!("no {what} of the plan set {set}"));
        let admission = || ready(admission_read(&*self.store, set));
        let admission = again::stored("reading the apply's admission", admission).await?;
        let (_, admission) = admission.ok_or_else(|| missing("apply"))?;
        let start = Some(self.me.launch.as_str());
        if admission.key.as_deref() != start || admission.withdrawn {
            return Ok(false);
        }
        // the lease, taken once: never over this start's own record, which
        // another execution of it or a pass that ended it wrote, nor by an
        // execution reported ended
        let find = || {
            let (generation, found) = outcomes_read(&*self.store, set)?;
            let found = found.filter(|o| o.key == self.me.launch);
            let free = || Outcomes {
                key: self.me.launch.clone(),
                execution: None,
                renewed: None,
                roots: (admission.roots.iter())
                    .map(|r| RootApply::new(r, ApplyState::Pending))
                    .collect(),
                ended: false,
            };
            Ok(Some((generation, found.unwrap_or_else(free))))
        };
        if (self.me.take_in(&*self.store, set, find).await?).is_none() {
            return Ok(false);
        }
        (self.me)
            .renewing::<Outcomes, _>(&self.store, set, self.applies(&admission))
            .await
    }

    /// Applies the roots of `admission`, whose run's lease it holds: `false`
    /// once it holds it no more, and nothing is applied or kept from then on.
    async fn applies(&self, admission: &Admission) -> Result<bool, StoreError> {
        let set = admission.set.as_str();
        let missing = |what: &str| StoreError::Io(format!("no {what} of the plan set {set}"));
        let run = || ready(run_read(&*self.store, set));
        let run = again::stored("reading the root run of the plans", run).await?;
        let (_, run) = run.ok_or_else(|| missing("root run"))?;
        let saved = || ready(saved_set(&*self.store, set));
        let saved = again::stored("reading the plan set", saved).await?;
        let saved = saved.ok_or_else(|| missing("saved plans"))?;
        let dir = self.work.join(format!("roots-apply-{set}"));
        let ready = self.applying(&run, saved.binary.as_ref(), &dir).await;
        let admitted = (run.plan.iter()).filter(|r| admission.roots.contains(&r.name));
        for (i, root) in admitted.enumerate() {
            if i > 0 {
                fault!(self.faults, "between-root-applies");
            }
            if !self
                .mark(set, &root.name, ApplyState::Applying, None)
                .await?
            {
                return Ok(false);
            }
            let applied = match &ready {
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
                Err(e) => Some(Err(e.clone())),
            };
            let (state, output) = match applied {
                Some(Ok(output)) => (ApplyState::Applied, output),
                Some(Err(output)) => (ApplyState::Failed, output),
                None => return Ok(false),
            };
            let Some(link) = self.keep_output(set, i as u64 + 1, &output).await else {
                return Ok(false);
            };
            let shown = (logs::excerpt(&output), link);
            if !self.mark(set, &root.name, state, Some(&shown)).await? {
                return Ok(false);
            }
        }
        self.end(set).await
    }

    /// The link to `output`, kept as the `number`th of the apply of `set`;
    /// empty when it cannot be kept: that costs no root its outcome. `None`,
    /// nothing kept, when this execution no longer holds the run's lease.
    async fn keep_output(&self, set: &str, number: u64, output: &str) -> Option<String> {
        let name = format!("{}apply-{set}", logs::ROOTS);
        let leads = || self.me.leading::<Outcomes>(&*self.store, set);
        match logs::keep_again(&*self.store, &name, number, output, leads).await {
            Ok(link) => link.map(|mut link| {
                logs::under(&self.settings.public_url, &mut link);
                link
            }),
            Err(e) => {
                eprintln!("the apply of the plan set {set}: {e}");
                Some(String::new())
            }
        }
    }

    /// One root's apply from the bytes saved for it: its output, `Err`
    /// when it failed; `None`, nothing applied, when the lease was lost
    /// before the tool was to apply them.
    async fn apply_root(
        &self,
        set: &str,
        attempt: u64,
        root: &str,
        request: &PlanRequest,
    ) -> Result<Option<Result<String, String>>, StoreError> {
        // exactly the files of the attempt that saved the set
        let (plan, lock) = (plan_key(set, attempt, root), lock_key(set, attempt, root));
        let plan = || ready(self.store.get(&plan));
        let Some(plan) = again::stored("reading a saved plan", plan).await? else {
            return Ok(Some(Err(format!(
                "no plan of {root} is saved in the plan set {set}\n"
            ))));
        };
        let lock = || ready(self.store.get(&lock));
        let lock = again::stored("reading a saved lock file", lock).await?;
        let written = write(&request.out, &plan.value)
            .and_then(|()| lock.map_or(Ok(()), |lock| write(&request.lock, &lock.value)));
        if let Err(e) = written {
            return Ok(Some(Err(format!(
                "writing the saved plan of {root}: {e}\n"
            ))));
        }
        let lease = ApplyLease { run: self, set };
        Ok(match self.iac.apply_plan(request, &lease).await {
            Ok(applied) => applied.map(|logged| Ok(logged.output)),
            Err(e) => Some(Err(tool_error(&e)?)),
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
    async fn mark(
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
        .await
    }

    /// Ends the run on its record, its lease released.
    async fn end(&self, set: &str) -> Result<bool, StoreError> {
        self.update(set, |apply| apply.ended = true).await
    }

    /// Writes `change` on the run's record while this execution holds it.
    async fn update(
        &self,
        set: &str,
        change: impl Fn(&mut Outcomes) + Send + Sync,
    ) -> Result<bool, StoreError> {
        self.me.update(&*self.store, set, change).await
    }
}

/// The lease of the apply run of `set`, asked for right before a saved plan
/// is applied.
struct ApplyLease<'a> {
    run: &'a RootRun,
    set: &'a str,
}

#[async_trait]
impl StillLeads for ApplyLease<'_> {
    async fn leads(&self) -> anyhow::Result<bool> {
        let (me, store) = (&self.run.me, &*self.run.store);
        Ok(me.leads::<Outcomes>(store, self.set).await?)
    }
}

fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, bytes)
}
