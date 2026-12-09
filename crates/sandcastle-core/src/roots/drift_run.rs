//! The execution of a drift plan ([`super::drift_plan`]): every root of its
//! record planned on its repository's commit, each repository in a checkout
//! of its own read with a token of its own, saving no plan.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use crate::{
    binaries::Binaries,
    closure::{Checkout, Fetch},
    config::Config,
    control,
    process::ToolFailed,
    providers::{GitHub, IacRunner, PlanRequest},
    store::{Store, StoreError},
};

use super::{
    drift::DriftState,
    drift_output::{DriftOutput, output_put},
    drift_plan::{DriftRepo, DriftRun, drift_run_put, drift_run_read},
};

/// A drift run, as `sandcastle drift-run` puts it together.
pub struct DriftExecution {
    pub store: Arc<dyn Store>,
    /// GitHub by repository, each with a token reading that one alone.
    pub github: BTreeMap<String, Arc<dyn GitHub>>,
    pub iac: Arc<dyn IacRunner>,
    pub binaries: Arc<Binaries>,
    /// The runs' scratch space: this one's directory there goes with it.
    pub work: PathBuf,
    pub execution: String,
    pub launch: String,
}

impl DriftExecution {
    /// Runs the drift run `id`: `false` when its lease is not this start's.
    ///
    /// # Errors
    ///
    /// When the Store fails.
    pub async fn run(&self, id: &str) -> Result<bool, StoreError> {
        // the lease, taken again after a write that came first (the pass
        // recording this start)
        let run = loop {
            let (generation, Some(mut run)) = drift_run_read(&*self.store)? else {
                return Ok(false);
            };
            if run.id != id || run.key != self.launch || run.execution.is_some() || run.ended {
                return Ok(false);
            }
            run.execution = Some(self.execution.clone());
            if drift_run_put(&*self.store, &run, generation)? {
                break run;
            }
        };
        let dir = self.work.join(format!("drift-{id}"));
        for (i, repo) in run.repos.iter().enumerate() {
            self.plan_repo(&run, repo, &dir.join(i.to_string())).await?;
        }
        // best effort: what stays is scratch
        let _ = std::fs::remove_dir_all(&dir);
        while let (generation, Some(mut now)) = drift_run_read(&*self.store)? {
            if now.id != id || now.ended {
                break;
            }
            now.ended = true;
            if drift_run_put(&*self.store, &now, generation)? {
                break;
            }
        }
        Ok(true)
    }

    /// Plans each root of `repo` under `dir`, its output written before the
    /// next begins. A checkout or a binary that fails fails every root.
    async fn plan_repo(
        &self,
        run: &DriftRun,
        repo: &DriftRepo,
        dir: &std::path::Path,
    ) -> Result<(), StoreError> {
        let Ok(commit) = &repo.commit else {
            return Ok(());
        };
        if repo.roots.is_empty() {
            return Ok(());
        }
        let ready = self.ready(&repo.repo, commit, dir).await;
        for root in &repo.roots {
            let (state, output) = match &ready {
                Ok((tree, binary, iac)) => {
                    let work = dir.join("roots").join(&root.name);
                    let request = PlanRequest {
                        binary: binary.clone(),
                        iac: iac.clone(),
                        tree: tree.clone(),
                        dir: tree.join(&root.path),
                        out: work.join("plan"),
                        lock: work.join("lock"),
                        work,
                    };
                    match self.iac.drift(&request).await {
                        Ok(plan) if plan.value => (DriftState::Drifted, plan.output),
                        Ok(plan) => (DriftState::Clear, plan.output),
                        Err(e) => {
                            let text = e.downcast_ref::<ToolFailed>();
                            let text = text.map_or_else(
                                || format!("{e:#}\n"),
                                |f| format!("{}{f}\n", f.output),
                            );
                            (DriftState::Failed, text)
                        }
                    }
                }
                Err(e) => (DriftState::Failed, e.clone()),
            };
            output_put(
                &*self.store,
                &DriftOutput {
                    run: run.id.clone(),
                    root: root.name.clone(),
                    repo: repo.repo.clone(),
                    commit: commit.clone(),
                    at: run.at.clone(),
                    state,
                    output,
                },
            )?;
        }
        Ok(())
    }

    /// The checkout of `repo` at `commit` under `dir`, and the config's
    /// binary (its path and which it is), or why there is none.
    async fn ready(
        &self,
        repo: &str,
        commit: &str,
        dir: &std::path::Path,
    ) -> Result<(PathBuf, String, String), String> {
        let config = control::current(&*self.store)
            .map_err(|e| format!("reading the config in effect: {e}"))?
            .ok_or("no config is in effect")?;
        let config = Config::from_yaml(&config.1.content)
            .map_err(|e| format!("the config in effect: {e:#}"))?;
        let resolved = self.binaries.configured(config.iac.as_ref(), &*self.iac);
        let resolved = resolved.await.map_err(|e| format!("{e:#}"))?;
        let github = (self.github.get(repo)).ok_or_else(|| format!("no token reads {repo}"))?;
        let fetch = Fetch {
            github: &**github,
            dir: dir.join("checkout"),
        };
        let checkout = fetch.checkout(repo, commit).await;
        let checkout = checkout.map_err(|e| format!("checking out {commit}: {e:#}"))?;
        let checkout = checkout.ok_or_else(|| format!("{commit} is no commit of {repo}"))?;
        let binary = resolved.path.display().to_string();
        Ok((checkout, binary, resolved.iac.binary))
    }
}
