//! The execution of a drift plan ([`super::drift_plan`]): every root of its
//! record planned on its repository's commit, each repository in a checkout
//! of its own read with a token of its own, saving no plan.

use std::{
    collections::BTreeMap,
    future::ready,
    ops::ControlFlow::{Break, Continue},
    path::PathBuf,
    sync::Arc,
};

use crate::{
    again,
    binaries::Binaries,
    closure::{Checkout, Fetch},
    config::Config,
    control::Current,
    providers::{GitHub, IacRunner, PlanRequest},
    store::{Store, StoreError},
};

use super::{
    drift::DriftState,
    drift_output::{DriftOutput, output_put},
    drift_plan::{DriftRepo, DriftRun},
    lease::Holder,
    plan::{config, tool_error},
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
    /// This execution, the holder of its run's lease.
    pub me: Holder,
}

impl DriftExecution {
    /// Runs the drift run `id`: `false` when its lease is not this start's.
    ///
    /// # Errors
    ///
    /// When the Store fails.
    pub async fn run(&self, id: &str) -> Result<bool, StoreError> {
        // boxed: deep in its callers' futures
        again::bearing(self.me.clock.clone(), Box::pin(self.running(id))).await
    }

    async fn running(&self, id: &str) -> Result<bool, StoreError> {
        let store = &*self.store;
        let Some(run) = self.me.take::<DriftRun>(store, id).await? else {
            return Ok(false);
        };
        (self.me)
            .renewing::<DriftRun, _>(&self.store, id, self.planning(&run))
            .await
    }

    /// Plans the roots of `run`, whose lease it holds: `false` once it holds
    /// it no more, and nothing is planned or kept from then on.
    async fn planning(&self, run: &DriftRun) -> Result<bool, StoreError> {
        let dir = self.work.join(format!("drift-{}", run.id));
        for (i, repo) in run.repos.iter().enumerate() {
            if !self.plan_repo(run, repo, &dir.join(i.to_string())).await? {
                break;
            }
        }
        // best effort: what stays is scratch
        let _ = std::fs::remove_dir_all(&dir);
        (self.me)
            .update(&*self.store, &run.id, |r: &mut DriftRun| r.ended = true)
            .await
    }

    /// Plans each root of `repo` under `dir`, its output written before the
    /// next begins: `false` once the lease is lost. A checkout or a binary
    /// that fails fails every root.
    async fn plan_repo(
        &self,
        run: &DriftRun,
        repo: &DriftRepo,
        dir: &std::path::Path,
    ) -> Result<bool, StoreError> {
        let Ok(commit) = &repo.commit else {
            return Ok(true);
        };
        if repo.roots.is_empty() {
            return Ok(true);
        }
        let leads = || self.me.leads::<DriftRun>(&*self.store, &run.id);
        let checked = self.ready(&repo.repo, commit, dir).await?;
        for root in &repo.roots {
            if !leads().await? {
                return Ok(false);
            }
            let (state, output) = match &checked {
                Ok((tree, binary, iac)) => {
                    let work = dir.join("roots").join(&root.name);
                    let request = PlanRequest {
                        repo: root.repo.clone(),
                        root: root.name.clone(),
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
                        Err(e) => (DriftState::Failed, tool_error(&e)?),
                    }
                }
                Err(e) => (DriftState::Failed, e.clone()),
            };
            let output = DriftOutput {
                run: run.id.clone(),
                root: root.name.clone(),
                repo: repo.repo.clone(),
                commit: commit.clone(),
                at: run.at.clone(),
                state,
                output,
            };
            // asked before each attempt: a pass may end the run in a pause
            let before = || async {
                let leads = leads().await?;
                Ok(if leads { Continue(()) } else { Break(false) })
            };
            let put = |()| ready(output_put(&*self.store, &output).map(|()| Some(true)));
            if !again::stored_on("keeping a root's drift plan", before, put).await? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The checkout of `repo` at `commit` under `dir`, and the config's
    /// binary (its path and which it is), or why there is none.
    ///
    /// # Errors
    ///
    /// When the Store fails: no reason of a root's failure.
    async fn ready(
        &self,
        repo: &str,
        commit: &str,
        dir: &std::path::Path,
    ) -> Result<Result<(PathBuf, String, String), String>, StoreError> {
        let config = config(&*self.store).await?;
        Ok(self.checked_out(repo, commit, dir, config).await)
    }

    async fn checked_out(
        &self,
        repo: &str,
        commit: &str,
        dir: &std::path::Path,
        config: Option<Current>,
    ) -> Result<(PathBuf, String, String), String> {
        let config = config.ok_or("no config is in effect")?;
        let config = Config::from_yaml(&config.content)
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
