//! A root run: the execution that plans the roots of one plan set of an
//! approval on its merge commit (PRD §14).
//!
//! It takes its lease in its record ([`super::run`]) only when the record
//! names its launch key, no execution holds it yet and it lives itself
//! ([`super::lease`]); once the record names another start it writes
//! nothing more. It reads GitHub with
//! the token it was given alone, checks the merge commit out as a run
//! checks out any commit ([`crate::closure::Fetch`]), and plans each root of
//! its record in that root's directory with the config's binary and the
//! backend the root's code declares ([`crate::providers::IacRunner::plan`]).
//! Each plan's output is kept behind a link to full output, its plan file
//! and the dependency lock file `init` wrote in the Store; the set is saved
//! under its id (`roots/run/sets/<id>`), with the exact identity of the binary
//! that made it, and named
//! on the run's record. A pass, which reads the PR's live head, publishes
//! it ([`super::publish`]): the run itself writes nothing of the PR.

use std::{future::ready, path::PathBuf, sync::Arc};

use crate::{
    again,
    basis::Basis,
    binaries::Binaries,
    bundles::IacBinary,
    closure::{Checkout, Fetch},
    config::{Config, Settings},
    control::{self, Current},
    faults::{Faults, fault},
    logs,
    process::ToolFailed,
    providers::{GitHub, IacRunner, PlanRequest},
    store::{Store, StoreError, faulted},
};

use super::{
    Holder, PlanSet, RootPlan, RunRecord,
    keys::PLAN_SETS,
    run::{lock_key, plan_key, run_read},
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
    /// The runs' scratch space: each run's checkout, plans and tool's data
    /// under a directory of its own, `<work>/roots-<set>/` for a plan,
    /// `<work>/roots-apply-<set>/` for an apply.
    pub work: PathBuf,
    /// This execution, the holder of its run's lease.
    pub me: Holder,
    /// The fault-injection points a test arms.
    pub faults: Faults,
}

impl RootRun {
    /// Runs the root run of the plan set `id`: the id of the plan set it
    /// saved; `None` when the lease is not this start's.
    ///
    /// # Errors
    ///
    /// When the Store fails.
    pub async fn run(&self, id: &str) -> Result<Option<String>, StoreError> {
        // boxed: deep in its callers' futures
        again::reading(self.me.clock.clone(), Box::pin(self.running(id))).await
    }

    async fn running(&self, id: &str) -> Result<Option<String>, StoreError> {
        let store = &*self.store;
        self.me.planned(store, id).await?;
        let Some(run) = self.me.take::<RunRecord>(store, id).await? else {
            return Ok(None);
        };
        (self.me)
            .renewing::<RunRecord, _>(&self.store, id, self.saving(&run))
            .await
    }

    /// Plans the roots of `run`, whose lease it holds, and saves the set:
    /// its id; `None` once it holds the lease no more.
    async fn saving(&self, run: &RunRecord) -> Result<Option<String>, StoreError> {
        let Some(set) = self.plans(run).await? else {
            return Ok(None);
        };
        let key = format!("{PLAN_SETS}{}", set.id);
        let value = serde_json::to_vec(&set).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
        fault!(self.faults, "before-plan-set-save");
        if !self.leads(&run.id).await? {
            return Ok(None);
        }
        // its commit point: an attempt that saved it first holds the set
        match self.store.put(&key, &value, 0) {
            Ok(_) | Err(StoreError::Conflict(_)) => {}
            Err(e) => return Err(e),
        }
        fault!(self.faults, "after-plan-set-save");
        // the lease released: the run ended with its set, which a pass
        // publishes ([`super::publish`])
        (self.me)
            .update(&*self.store, &run.id, |r: &mut RunRecord| {
                r.set = Some(set.id.clone());
            })
            .await?;
        Ok(Some(set.id))
    }

    /// Whether this execution still holds the lease of the root run `id`.
    async fn leads(&self, id: &str) -> Result<bool, StoreError> {
        self.me.leads::<RunRecord>(&*self.store, id).await
    }

    /// Plans each root of `run` on its merge commit: the plan set; `None`
    /// once it holds the lease no more, and nothing is planned or kept from
    /// then on. A checkout or a binary that fails fails every root with that
    /// error; a fault of the Store fails none, it ends the run.
    async fn plans(&self, run: &RunRecord) -> Result<Option<PlanSet>, StoreError> {
        let id = run.id.clone();
        let ready = self.ready(run).await?;
        let mut roots = Vec::new();
        for (i, root) in run.plan.iter().enumerate() {
            if !self.leads(&id).await? {
                return Ok(None);
            }
            let planned = match &ready {
                Ok((checkout, binary, iac)) => {
                    let request = PlanRequest {
                        repo: root.repo.clone(),
                        root: root.name.clone(),
                        binary: binary.clone(),
                        iac: iac.binary.clone(),
                        tree: checkout.clone(),
                        dir: checkout.join(&root.path),
                        out: self.dir(run).join("plans").join(&root.name),
                        lock: self.dir(run).join("locks").join(&root.name),
                        work: self.dir(run).join("roots").join(&root.name),
                    };
                    self.plan(&id, run.attempt, &root.name, &request).await?
                }
                Err(e) => Some((false, e.clone())),
            };
            let Some((ok, output)) = planned else {
                return Ok(None);
            };
            let name = format!("{}plan-{id}", logs::ROOTS);
            let mut link = logs::keep_again(&*self.store, &name, i as u64 + 1, &output).await?;
            logs::under(&self.settings.public_url, &mut link);
            roots.push(RootPlan {
                root: root.name.clone(),
                path: root.path.clone(),
                ok,
                excerpt: logs::excerpt(&output),
                link,
            });
        }
        Ok(Some(PlanSet {
            id,
            approval: run.approval.clone(),
            merge: run.merge.clone(),
            roots,
            binary: ready.ok().map(|(_, _, iac)| iac),
            apply: None,
            attempt: run.attempt,
        }))
    }

    /// One root's plan: whether it was made and saved, and its output;
    /// `None`, nothing saved, when the lease was lost meanwhile.
    async fn plan(
        &self,
        set: &str,
        attempt: u64,
        root: &str,
        request: &PlanRequest,
    ) -> Result<Option<(bool, String)>, StoreError> {
        let planned = self.iac.plan(request).await;
        if !self.leads(set).await? {
            return Ok(None);
        }
        Ok(Some(match planned {
            Ok(logged) => {
                let file = std::fs::read(&request.out)
                    .map_err(|e| format!("reading the plan file of {root}: {e}"));
                match file {
                    Ok(bytes) => {
                        keep(&*self.store, &plan_key(set, attempt, root), &bytes)?;
                        // `init` writes none when the root needs no provider
                        if let Ok(lock) = std::fs::read(&request.lock) {
                            keep(&*self.store, &lock_key(set, attempt, root), &lock)?;
                        }
                        (true, logged.output)
                    }
                    Err(e) => (false, format!("{}{e}\n", logged.output)),
                }
            }
            Err(e) => (false, tool_error(&e)?),
        }))
    }

    /// The checkout of the merge commit and the config's binary (its path
    /// and exactly which it is), or why there is none.
    ///
    /// # Errors
    ///
    /// When the Store fails: no reason of a root's failure.
    async fn ready(
        &self,
        run: &RunRecord,
    ) -> Result<Result<(PathBuf, String, IacBinary), String>, StoreError> {
        let config = config(&*self.store).await?;
        Ok(self.checked_out(run, config).await)
    }

    async fn checked_out(
        &self,
        run: &RunRecord,
        config: Option<Current>,
    ) -> Result<(PathBuf, String, IacBinary), String> {
        let config = config.ok_or("no config is in effect")?;
        let config = Config::from_yaml(&config.content)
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
        Ok((checkout, binary, resolved.iac))
    }

    /// The attempt's own directory: a dead attempt's files are never read.
    fn dir(&self, run: &RunRecord) -> PathBuf {
        self.work.join(format!("roots-{}-{}", run.id, run.attempt))
    }
}

impl Holder {
    /// The record of the root run of the plan set `id`, read before its
    /// lease is taken. The fault of the Store this ends the run's start on
    /// is noted there as any later one is.
    ///
    /// # Errors
    ///
    /// When the Store fails or there is none.
    pub async fn planned(&self, store: &dyn Store, id: &str) -> Result<RunRecord, StoreError> {
        let record = || ready(run_read(store, id));
        let record = again::stored("reading the root run's record", record).await;
        let record = record.inspect_err(|e| self.crashed::<RunRecord>(store, id, e))?;
        let none = || StoreError::Io(format!("no root run of the plan set {id}"));
        Ok(record.ok_or_else(none)?.1)
    }
}

/// The config in effect, as a run of the roots reads it.
pub(super) async fn config(store: &dyn Store) -> Result<Option<Current>, StoreError> {
    let current = || ready(control::current(store));
    let current = again::stored("reading the config in effect", current).await?;
    Ok(current.map(|(_, config)| config))
}

/// What a root's output shows of the error `e` of its tool, or of what comes
/// before it.
///
/// # Errors
///
/// The fault of the Store that caused `e`: the run's, no root's.
pub(super) fn tool_error(e: &anyhow::Error) -> Result<String, StoreError> {
    if let Some(StoreError::Io(fault)) = faulted(e) {
        return Err(StoreError::Io(fault.clone()));
    }
    Ok(e.downcast_ref::<ToolFailed>()
        .map_or_else(|| format!("{e:#}\n"), |f| format!("{}{f}\n", f.output)))
}

/// Writes `bytes` under `key` only when absent: a run of the same set
/// writes the same.
pub(super) fn keep(store: &dyn Store, key: &str, bytes: &[u8]) -> Result<(), StoreError> {
    match store.put(key, bytes, 0) {
        Ok(_) | Err(StoreError::Conflict(_)) => Ok(()),
        Err(e) => Err(e),
    }
}
