//! The drift plan: every root of the config planned on the tip of its
//! repository's default branch, saving no set, writing no state and taking
//! no hold (PRD §14).
//!
//! The first pass of a UTC day claims the day's run; an operator's command
//! claims one at any time. One run at a time is recorded, under
//! [`DRIFT_RUN`]: its claim is a write conditional on the generation read,
//! so two passes start one. A root a PR holds is skipped. The execution
//! ([`super::drift_run`]) writes each root's output under
//! `drift-plans/<run>/<root>` and ends its record; a pass then puts the
//! outcomes on each repository's drift ([`super::drift`]), where a root
//! found as it was before changes nothing. A run found dead is ended, never
//! started again: its roots without an output read failed until the next.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    config::{Config, Root},
    ops::{OpError, Ops},
    staging::rfc3339,
    store::{Store, StoreError},
};

use super::{
    apply::refused,
    drift::{DriftState, Found, ROOT_DRIFT, drift_read, update},
    event::unavailable,
    lock::locks_read,
};

/// The record of the last drift run.
pub const DRIFT_RUN: &str = "drift-run";

/// The outputs of the drift plans, `<run>/<root>`.
pub const DRIFT_PLANS: &str = "drift-plans/";

/// A drift run: its claim, its lease and what it plans.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriftRun {
    /// `<day>.<number>`, the number counting the instance's drift runs.
    pub id: String,
    pub number: u64,
    /// The UTC day it was claimed on (`YYYY-MM-DD`), whose run it is, and
    /// the time.
    pub day: String,
    pub at: String,
    /// The process that claimed it, the launch key of its start, the
    /// execution that start returned and the one that took its lease.
    pub launcher: String,
    pub key: String,
    pub started: Option<String>,
    pub execution: Option<String>,
    pub repos: Vec<DriftRepo>,
    /// Its execution ended, or was found dead; then its outcomes were put
    /// on the repositories' drift.
    pub ended: bool,
    pub recorded: bool,
}

/// What a drift run plans of one repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriftRepo {
    pub repo: String,
    /// The tip of its default branch; or why it could not be read, every
    /// root of it then failed.
    pub commit: Result<String, String>,
    pub roots: Vec<Root>,
    /// The roots skipped, each with the PR holding it.
    pub skipped: BTreeMap<String, String>,
}

/// One root's plan of a drift run, as its link reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriftOutput {
    pub run: String,
    pub root: String,
    pub repo: String,
    pub commit: String,
    pub at: String,
    /// `clear`, `drifted` or `failed`.
    pub state: DriftState,
    pub output: String,
}

/// The answer of an operator's drift plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DriftPlanned {
    /// The run, and whether it ran already.
    pub run: String,
    pub running: bool,
    /// The roots it plans, and those skipped with the PR holding each.
    pub roots: Vec<String>,
    pub skipped: BTreeMap<String, String>,
}

impl DriftRun {
    fn answer(&self, running: bool) -> DriftPlanned {
        let roots = self.repos.iter().flat_map(|r| &r.roots);
        DriftPlanned {
            run: self.id.clone(),
            running,
            roots: roots.map(|r| r.name.clone()).collect(),
            skipped: (self.repos.iter())
                .flat_map(|r| r.skipped.clone())
                .collect(),
        }
    }
}

/// The last drift run and its generation (0: none yet).
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn drift_run_read(store: &dyn Store) -> Result<(u64, Option<DriftRun>), StoreError> {
    let Some(record) = store.get(DRIFT_RUN)? else {
        return Ok((0, None));
    };
    let run = serde_json::from_slice(&record.value)
        .map_err(|e| StoreError::Io(format!("{DRIFT_RUN}: {e}")))?;
    Ok((record.generation, Some(run)))
}

/// Writes `run` if the record is still at `generation`: `false` when
/// another write came first.
pub(super) fn drift_run_put(
    store: &dyn Store,
    run: &DriftRun,
    generation: u64,
) -> Result<bool, StoreError> {
    let value = serde_json::to_vec(run).expect("a record serializes");
    match store.put(DRIFT_RUN, &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// The key of a root's output in a drift run.
pub(super) fn output_key(run: &str, root: &str) -> String {
    format!("{DRIFT_PLANS}{run}/{root}")
}

/// The link of the output under `key` as a body of the drift issue holds
/// it, less the instance's URL.
fn output_link(key: &str) -> String {
    format!("/v1/{key})")
}

fn output_read(
    store: &dyn Store,
    run: &str,
    root: &str,
) -> Result<Option<DriftOutput>, StoreError> {
    let key = output_key(run, root);
    let Some(record) = store.get(&key)? else {
        return Ok(None);
    };
    let output =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    Ok(Some(output))
}

pub(super) fn output_put(store: &dyn Store, output: &DriftOutput) -> Result<(), StoreError> {
    let value = serde_json::to_vec(output).expect("a record serializes");
    super::plan::keep(store, &output_key(&output.run, &output.root), &value)
}

impl Ops {
    /// What a pass does of drift: the last run settled, the day's run
    /// started once, then what GitHub does not show yet published.
    ///
    /// # Errors
    ///
    /// When the Store fails, or GitHub as the day's run is claimed.
    pub(crate) async fn drift_pass(&self, done: &mut Vec<String>) -> Result<(), OpError> {
        if !self.runs_roots() {
            return Ok(());
        }
        self.settle_drift(done).await?;
        let (_, last) = drift_run_read(&*self.store)?;
        let today = rfc3339(self.clock.now())[..10].to_owned();
        let due = last.is_none_or(|run| run.recorded && run.day != today);
        let started = match self.current()? {
            Some(config) if due && !config.roots.all().is_empty() => {
                self.start_drift(&config).await.map(Some)
            }
            _ => Ok(None),
        };
        if let Ok(Some(run)) = &started
            && !run.running
        {
            done.push(format!(
                "started the drift plan {} of {}",
                run.run,
                run.roots.join(", ")
            ));
        }
        // a run with every root skipped has ended already
        self.settle_drift(done).await?;
        self.publish_drift(done).await?;
        self.prune_outputs().await?;
        started.map(drop)
    }

    /// Runs a drift plan now, whatever the day's run did: the run started,
    /// or the one running.
    ///
    /// # Errors
    ///
    /// `roots_unsupported` on Google Cloud, `no_roots` when the config in
    /// effect has none, `github_unavailable`, or the Store's failure.
    pub async fn drift_plan(&self) -> Result<DriftPlanned, OpError> {
        if !self.runs_roots() {
            return Err(refused(
                "roots_unsupported",
                "long-lived roots do not run on Google Cloud yet: no drift plan is made".into(),
            ));
        }
        let config = self.current()?.filter(|c| !c.roots.all().is_empty());
        let config = config.ok_or_else(|| {
            refused(
                "no_roots",
                "the config in effect has no long-lived roots".into(),
            )
        })?;
        self.settle_drift(&mut Vec::new()).await?;
        let planned = self.start_drift(&config).await?;
        self.merge_due.notify_one();
        Ok(planned)
    }

    /// The output of the root `root` in the drift run `run`.
    ///
    /// # Errors
    ///
    /// `not_found` when there is none (any more), or the Store's failure.
    pub fn drift_output(&self, run: &str, root: &str) -> Result<DriftOutput, OpError> {
        output_read(&*self.store, run, root)?.ok_or_else(|| {
            refused(
                "not_found",
                format!("no output of `{root}` in the drift plan {run}"),
            )
        })
    }

    /// Claims a drift run of `config`'s roots and starts it, unless one
    /// runs: the run, and whether it ran already.
    async fn start_drift(&self, config: &Config) -> Result<DriftPlanned, OpError> {
        let (generation, last) = drift_run_read(&*self.store)?;
        if let Some(run) = last.as_ref().filter(|r| !r.recorded) {
            return Ok(run.answer(true));
        }
        let mut repos = Vec::new();
        let mut tokens = BTreeMap::new();
        let names: BTreeSet<&str> = config.roots.all().iter().map(|r| r.repo.as_str()).collect();
        for repo in names {
            let (_, locks) = locks_read(&*self.store, repo)?;
            let (held, roots): (Vec<&Root>, Vec<&Root>) = (config.roots.all().iter())
                .filter(|r| r.repo == repo)
                .partition(|r| locks.hold(&r.name).is_some());
            let ready = if roots.is_empty() {
                self.tip(repo).await
            } else {
                match self.tip(repo).await {
                    Ok(commit) => {
                        let what = format!("the read token of the drift plan of {repo}");
                        let token = self.bounded(&what, self.github.run_token(repo)).await;
                        token.map(|t| {
                            tokens.insert(repo.to_owned(), t);
                            commit
                        })
                    }
                    e => e,
                }
            };
            let pr = |r: &Root| {
                locks
                    .hold(&r.name)
                    .map_or_else(String::new, |h| h.pr.clone())
            };
            repos.push(DriftRepo {
                repo: repo.into(),
                commit: ready.map_err(|e| format!("{e:#}")),
                roots: roots.into_iter().cloned().collect(),
                skipped: held.iter().map(|r| (r.name.clone(), pr(r))).collect(),
            });
        }
        // GitHub down: nothing is claimed, a later pass tries again
        if let Some(Err(e)) = repos.iter().map(|r| &r.commit).find(|c| c.is_err())
            && repos.iter().all(|r| r.commit.is_err())
        {
            return Err(unavailable(format!("the drift plan: {e}")));
        }
        let at = rfc3339(self.clock.now());
        let number = last.map_or(0, |r| r.number) + 1;
        let run = DriftRun {
            id: format!("{}.{number}", &at[..10]),
            number,
            day: at[..10].into(),
            at,
            launcher: self.me.clone(),
            key: crate::receipts::new_request_id()?,
            started: None,
            execution: None,
            repos,
            // nothing to run when no token was minted
            ended: tokens.is_empty(),
            recorded: false,
        };
        if !drift_run_put(&*self.store, &run, generation)? {
            let (_, now) = drift_run_read(&*self.store)?;
            return now
                .map(|r| r.answer(true))
                .ok_or_else(|| refused("internal", format!("{DRIFT_RUN}: written and gone")));
        }
        if !run.ended {
            let started = self.executor.start_drift(&run.id, &run.key, &tokens).await;
            while let (generation, Some(mut now)) = drift_run_read(&*self.store)? {
                if now.key != run.key {
                    break;
                }
                match &started {
                    Ok(id) => now.started = Some(id.clone()),
                    // never started: its roots read failed
                    Err(_) => now.ended = true,
                }
                if drift_run_put(&*self.store, &now, generation)? {
                    break;
                }
            }
            started.map_err(|e| unavailable(format!("{e:#}")))?;
        }
        Ok(run.answer(false))
    }

    /// The tip of `repo`'s default branch.
    async fn tip(&self, repo: &str) -> anyhow::Result<String> {
        let what = format!("the default branch of {repo}");
        let branch = self
            .bounded(&what, self.github.default_branch(repo))
            .await?;
        let tip = self
            .bounded(&what, self.github.branch(repo, &branch))
            .await?;
        tip.ok_or_else(|| anyhow::anyhow!("{what}: no branch {branch}"))
    }

    /// Ends the last drift run when it is dead, and puts the outcomes of
    /// one ended on each repository's drift, once.
    async fn settle_drift(&self, done: &mut Vec<String>) -> Result<(), OpError> {
        let (generation, Some(mut run)) = drift_run_read(&*self.store)? else {
            return Ok(());
        };
        if run.recorded {
            return Ok(());
        }
        if !run.ended {
            let execution = run.execution.clone().or_else(|| run.started.clone());
            if !self.start_dead(execution, &run.launcher, &run.key).await? {
                return Ok(());
            }
            run.ended = true;
            done.push(format!(
                "the drift plan {} is dead: its roots not planned read failed",
                run.id
            ));
        }
        for repo in &run.repos {
            let mut found = BTreeMap::new();
            for root in &repo.roots {
                let output = self.outcome(&run, repo, &root.name)?;
                found.insert(root.name.clone(), outcome_of(&run, &output));
            }
            for (root, pr) in &repo.skipped {
                found.insert(
                    root.clone(),
                    Found {
                        state: DriftState::Skipped,
                        day: run.day.clone(),
                        commit: repo.commit.clone().unwrap_or_default(),
                        run: run.id.clone(),
                        held: Some(pr.clone()),
                        digest: String::new(),
                    },
                );
            }
            update(&*self.store, &repo.repo, |drift| {
                drift.plans = (found.iter())
                    .map(|(root, new)| {
                        let old = drift.plans.get(root).filter(|old| same(old, new));
                        (root.clone(), old.unwrap_or(new).clone())
                    })
                    .collect();
            })?;
        }
        run.recorded = true;
        if drift_run_put(&*self.store, &run, generation)? {
            done.push(format!("recorded the drift plan {}", run.id));
        }
        Ok(())
    }

    /// The outcome of `root` in `run`, ended: its output as the execution
    /// wrote it, else a failure written now, so that its link reads why.
    fn outcome(
        &self,
        run: &DriftRun,
        repo: &DriftRepo,
        root: &str,
    ) -> Result<DriftOutput, OpError> {
        if let Some(output) = output_read(&*self.store, &run.id, root)? {
            return Ok(output);
        }
        let output = DriftOutput {
            run: run.id.clone(),
            root: root.into(),
            repo: repo.repo.clone(),
            commit: repo
                .commit
                .clone()
                .unwrap_or_else(|_| "no commit read".into()),
            at: run.at.clone(),
            state: DriftState::Failed,
            output: repo
                .commit
                .clone()
                .err()
                .unwrap_or_else(|| "the drift run ended before it planned this root\n".into()),
        };
        output_put(&*self.store, &output)?;
        Ok(output)
    }

    /// Removes the outputs neither a repository's drift nor the body its
    /// issue last showed links any more, the last run's aside. While a body
    /// is being written, which may link any of them, none goes: a later pass
    /// removes them.
    async fn prune_outputs(&self) -> Result<(), StoreError> {
        // listed first: what a run started since writes is not among them
        let outputs = self.store.list(DRIFT_PLANS)?;
        let (_, Some(last)) = drift_run_read(&*self.store)? else {
            return Ok(());
        };
        let mut linked = BTreeSet::new();
        for key in self.store.list(ROOT_DRIFT)? {
            let repo = key[ROOT_DRIFT.len()..].replacen('.', "/", 1);
            let (_, drift) = drift_read(&*self.store, &repo)?;
            if self.publishing(&drift).await {
                return Ok(());
            }
            linked.extend(drift.plans.iter().map(|(root, f)| output_key(&f.run, root)));
            let shown = |key: &&String| drift.shown.contains(&output_link(key));
            linked.extend(outputs.iter().filter(shown).cloned());
        }
        for key in outputs {
            if linked.contains(&key) || key.starts_with(&output_key(&last.id, "")) {
                continue;
            }
            if let Some(record) = self.store.get(&key)? {
                match self.store.delete(&key, record.generation) {
                    Ok(()) | Err(StoreError::Conflict(_)) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }
}

fn outcome_of(run: &DriftRun, output: &DriftOutput) -> Found {
    // the tools print the refresh of a state's resources in no fixed order
    let mut lines: Vec<&str> = output.output.lines().collect();
    lines.sort_unstable();
    Found {
        state: output.state,
        day: run.day.clone(),
        commit: output.commit.clone(),
        run: run.id.clone(),
        held: None,
        digest: crate::assets::sha256(lines.join("\n").as_bytes()),
    }
}

/// Whether a plan found a root as it was before: clear again, skipped for
/// the same PR, or with the same output on the same commit.
fn same(old: &Found, new: &Found) -> bool {
    old.state == new.state
        && match new.state {
            DriftState::Clear => true,
            DriftState::Skipped => old.held == new.held,
            DriftState::Drifted | DriftState::Failed => {
                (&old.commit, &old.digest) == (&new.commit, &new.digest)
            }
        }
}
