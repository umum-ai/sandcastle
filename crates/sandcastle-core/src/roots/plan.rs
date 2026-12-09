//! A root run: the execution that plans an approval's roots on its merge
//! commit (PRD §14).
//!
//! It takes its lease in its record ([`super::run`]) only when the record
//! names its launch key and no execution holds it yet. It reads GitHub with
//! the token it was given alone, checks the merge commit out as a run
//! checks out any commit ([`crate::closure::Fetch`]), and plans each root of
//! its record in that root's directory with the config's binary and the
//! backend the root's code declares ([`crate::providers::IacRunner::plan`]).
//! Each plan's output is kept behind a link to full output, its plan file
//! in the Store; the set is saved under its id (`plan-sets/<id>`), then
//! published on the PR's record only while the approval and merge commit
//! it was given are still the PR's current ones. The PR's reply then owes
//! it, and the passes publish it: the run itself posts nothing.

use std::{path::PathBuf, sync::Arc};

use crate::{
    basis::Basis,
    binaries::Binaries,
    clock::Clock,
    closure::{Checkout, Fetch},
    config::{Config, Settings},
    control, logs,
    process::ToolFailed,
    providers::{GitHub, IacRunner, PlanRequest},
    staging::rfc3339,
    store::{Store, StoreError},
};

use super::{
    PLAN_SETS, PLANS, PlanSet, RootPlan, RunRecord, owe_reply, put, read,
    run::{run_put, run_read},
};

/// A root run, as `sandcastle root-run` puts it together.
pub struct RootRun {
    /// The instance settings: its public URL, for the links.
    pub settings: Arc<Settings>,
    pub store: Arc<dyn Store>,
    /// GitHub with the run's own token: it reads the PR's repository alone.
    pub github: Arc<dyn GitHub>,
    pub iac: Arc<dyn IacRunner>,
    /// The `IaC` binaries: shipped, kept and downloaded.
    pub binaries: Arc<Binaries>,
    pub clock: Arc<dyn Clock>,
    /// The run's own scratch space: the checkout, the plans and the tool's
    /// data, `<work>/roots-<approval>/`.
    pub work: PathBuf,
    /// This execution's id, as the Executor that launched it returned it.
    pub execution: String,
    /// The key it was launched with: it takes the lease only while the
    /// record names that key.
    pub launch: String,
}

impl RootRun {
    /// Runs the root run of the approval `approval`: the id of the plan set
    /// it saved; `None` when the lease is not this start's.
    ///
    /// # Errors
    ///
    /// When the Store fails.
    pub async fn run(&self, approval: &str) -> Result<Option<String>, StoreError> {
        let Some((generation, mut run)) = run_read(&*self.store, approval)? else {
            return Err(StoreError::Io(format!(
                "no root run of approval {approval}"
            )));
        };
        if run.key != self.launch || run.execution.is_some() {
            return Ok(None);
        }
        run.execution = Some(self.execution.clone());
        if !run_put(&*self.store, &run, generation)? {
            return Ok(None);
        }
        let set = self.plans(&run).await?;
        let key = format!("{PLAN_SETS}{}", set.id);
        let value = serde_json::to_vec(&set).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
        match self.store.put(&key, &value, 0) {
            Ok(_) | Err(StoreError::Conflict(_)) => {}
            Err(e) => return Err(e),
        }
        self.publish(&run, &set)?;
        // the lease released: the run ended with its set
        run.set = Some(set.id.clone());
        if let Some((generation, _)) = run_read(&*self.store, approval)? {
            run_put(&*self.store, &run, generation)?;
        }
        Ok(Some(set.id))
    }

    /// Plans each root of `run` on its merge commit: the plan set. A
    /// checkout or a binary that fails fails every root with that error.
    async fn plans(&self, run: &RunRecord) -> Result<PlanSet, StoreError> {
        let id = set_id(&run.approval, &run.merge);
        let ready = self.ready(run).await;
        let mut roots = Vec::new();
        for (i, root) in run.plan.iter().enumerate() {
            let (ok, output) = match &ready {
                Ok((checkout, binary, iac)) => {
                    let request = PlanRequest {
                        binary: binary.clone(),
                        iac: iac.clone(),
                        dir: checkout.join(&root.path),
                        out: self.dir(run).join("plans").join(&root.name),
                        work: self.dir(run).join("roots").join(&root.name),
                    };
                    self.plan(&id, &root.name, &request).await?
                }
                Err(e) => (false, e.clone()),
            };
            let name = format!("roots-{}", run.approval);
            let mut link = logs::keep(&*self.store, &name, i as u64 + 1, &output)?;
            logs::under(&self.settings.public_url, &mut link);
            roots.push(RootPlan {
                root: root.name.clone(),
                path: root.path.clone(),
                ok,
                excerpt: logs::excerpt(&output),
                link,
            });
        }
        Ok(PlanSet {
            id,
            approval: run.approval.clone(),
            merge: run.merge.clone(),
            roots,
            waiting: run.waiting.clone(),
        })
    }

    /// One root's plan: whether it was made and saved, and its output.
    async fn plan(
        &self,
        set: &str,
        root: &str,
        request: &PlanRequest,
    ) -> Result<(bool, String), StoreError> {
        match self.iac.plan(request).await {
            Ok(logged) => {
                let file = std::fs::read(&request.out)
                    .map_err(|e| format!("reading the plan file of {root}: {e}"));
                match file {
                    Ok(bytes) => {
                        let key = format!("{PLANS}{set}/{root}");
                        match self.store.put(&key, &bytes, 0) {
                            Ok(_) | Err(StoreError::Conflict(_)) => {}
                            Err(e) => return Err(e),
                        }
                        Ok((true, logged.output))
                    }
                    Err(e) => Ok((false, format!("{}{e}\n", logged.output))),
                }
            }
            Err(e) => Ok((
                false,
                e.downcast_ref::<ToolFailed>()
                    .map_or_else(|| format!("{e:#}\n"), |f| format!("{}{f}\n", f.output)),
            )),
        }
    }

    /// The checkout of the merge commit and the config's binary (its path
    /// and which it is), or why there is none.
    async fn ready(&self, run: &RunRecord) -> Result<(PathBuf, String, String), String> {
        let config = control::current(&*self.store)
            .map_err(|e| format!("reading the config in effect: {e}"))?
            .ok_or("no config is in effect")?;
        let config = Config::from_yaml(&config.1.content)
            .map_err(|e| format!("the config in effect: {e:#}"))?;
        let resolved = self.binaries.configured(config.iac.as_ref(), &*self.iac);
        let resolved = resolved.await.map_err(|e| format!("{e:#}"))?;
        let repo = Basis::parse(&run.basis).map_err(|e| e.message)?.repo;
        let fetch = Fetch {
            github: &*self.github,
            dir: self.dir(run).join("checkout"),
        };
        let checkout = fetch.checkout(&repo, &run.merge).await;
        let checkout = checkout.map_err(|e| format!("checking out the merge commit: {e:#}"))?;
        let checkout = checkout
            .ok_or_else(|| format!("the merge commit {} is no commit of {repo}", run.merge))?;
        let binary = resolved.path.display().to_string();
        Ok((checkout, binary, resolved.iac.binary))
    }

    fn dir(&self, run: &RunRecord) -> PathBuf {
        self.work.join(format!("roots-{}", run.approval))
    }

    /// Puts `set` on the PR's record while the run's approval and merge
    /// commit are still its current ones, and makes its reply owe it.
    fn publish(&self, run: &RunRecord, set: &PlanSet) -> Result<(), StoreError> {
        let basis = Basis::parse(&run.basis).map_err(|e| StoreError::Io(e.message))?;
        for _ in 0..3 {
            let Some((generation, mut pr)) = read(&*self.store, &basis)? else {
                return Ok(());
            };
            let current = pr.approval.as_deref() == Some(run.approval.as_str());
            let Some(approved) = pr.approved.as_mut().filter(|a| {
                current && a.id == run.approval && a.merge.as_deref() == Some(run.merge.as_str())
            }) else {
                return Ok(());
            };
            approved.plan = Some(set.clone());
            if put(&*self.store, &basis, &pr, generation)? {
                return owe_reply(&*self.store, &basis, &pr, &rfc3339(self.clock.now()));
            }
        }
        Ok(())
    }
}

/// The id of the plan set of `approval` on `merge`: the first 16 hex of
/// SHA-256 over the two.
#[must_use]
pub fn set_id(approval: &str, merge: &str) -> String {
    let text = format!("plan-set\n{approval}\n{merge}\n");
    super::hex16(&text)
}
