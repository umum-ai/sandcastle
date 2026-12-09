//! The root runs of approved PRs, claimed and launched by a pass of `serve`
//! or `sandcastle reconcile`.
//!
//! Once a PR's current approval has its merge commit and no plan set, a
//! pass claims its one root run: `root-runs/<approval id>`, written only
//! when absent, so a second pass, concurrent or later, claims none and
//! starts none. The record holds what the run plans (the selected roots,
//! as the approval selected them, none of whose upstream roots in the
//! selection waits for its apply), the roots that wait, the launch key and,
//! once the run took it, its lease. The pass mints the run's token (it
//! reads the contents of the PR's repository alone, on that repository's
//! installation) and gives it to the `Executor`'s start of the run. A root
//! run that dies is not replaced.

use serde::{Deserialize, Serialize};

use crate::{
    basis::Basis,
    config::Root,
    ops::{OpError, Ops},
    store::{Store, StoreError},
};

use super::{ROOT_PRS, RootPr, event::unavailable, read};

pub const ROOT_RUNS: &str = "root-runs/";
pub const PLAN_SETS: &str = "plan-sets/";
/// The saved plan files: `plans/<plan-set id>/<root>`.
pub const PLANS: &str = "plans/";

/// The record of an approval's one root run: its journal and its lease.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    /// `owner/repo#N` of the PR.
    pub basis: String,
    pub approval: String,
    pub head: String,
    pub base: String,
    pub base_sha: String,
    /// The merge commit it plans.
    pub merge: String,
    /// The roots it plans, as the approval selected them, in `depends_on`
    /// order.
    pub plan: Vec<Root>,
    /// The roots selected that wait for an upstream root's apply.
    pub waiting: Vec<Waiting>,
    /// The process that claimed it and the key of its one start.
    pub launcher: String,
    pub key: String,
    /// The execution holding its lease, once taken.
    pub execution: Option<String>,
    /// The plan set saved: the run ended, its lease released.
    pub set: Option<String>,
}

/// A selected root waiting for the apply of its upstream roots in the
/// selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    pub root: String,
    pub upstream: Vec<String>,
}

/// The plans a root run saved on a merge commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanSet {
    /// The first 16 hex of SHA-256 over the approval and the merge commit.
    pub id: String,
    pub approval: String,
    pub merge: String,
    pub roots: Vec<RootPlan>,
    pub waiting: Vec<Waiting>,
}

/// One root's plan in a set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootPlan {
    pub root: String,
    pub path: String,
    /// Whether the plan was made and saved.
    pub ok: bool,
    /// The end of its output.
    pub excerpt: String,
    /// The link to its full output, under the instance's public URL.
    pub link: String,
}

/// The root run of the approval `id` and its generation, if claimed.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn run_read(store: &dyn Store, id: &str) -> Result<Option<(u64, RunRecord)>, StoreError> {
    let key = format!("{ROOT_RUNS}{id}");
    let Some(record) = store.get(&key)? else {
        return Ok(None);
    };
    let run =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    Ok(Some((record.generation, run)))
}

/// Writes `run` if its record is still at `generation` (0: only if absent).
pub(super) fn run_put(
    store: &dyn Store,
    run: &RunRecord,
    generation: u64,
) -> Result<bool, StoreError> {
    let key = format!("{ROOT_RUNS}{}", run.approval);
    let value = serde_json::to_vec(run).expect("a record serializes");
    match store.put(&key, &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// The roots of `pr`'s selection a run plans now, and those that wait: a
/// root waits while one of its upstream roots is selected too, for nothing
/// selected is applied yet.
#[must_use]
pub fn split(pr: &RootPr) -> (Vec<Root>, Vec<Waiting>) {
    let mut plan = Vec::new();
    let mut waiting = Vec::new();
    for root in &pr.defined {
        let upstream: Vec<String> = (root.depends_on.iter())
            .filter(|u| pr.roots.contains(u))
            .cloned()
            .collect();
        if upstream.is_empty() {
            plan.push(root.clone());
        } else {
            waiting.push(Waiting {
                root: root.name.clone(),
                upstream,
            });
        }
    }
    (plan, waiting)
}

impl Ops {
    /// Claims and starts the root run of each approval whose merge commit
    /// is made and that has none ([`super::run`]), and publishes the plan
    /// set of each that ended ([`super::publish`]): one line per thing done. A PR
    /// that fails is told on stderr and left to a later pass.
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
            for step in [self.root_run(&basis).await, self.publish_plan(&basis).await] {
                match step {
                    Ok(Some(line)) => done.push(line),
                    Ok(None) => {}
                    Err(e) => eprintln!("the root run of {}#{}: {e}", basis.repo, basis.number),
                }
            }
        }
        Ok(())
    }

    async fn root_run(&self, basis: &Basis) -> Result<Option<String>, OpError> {
        let Some((_, pr)) = read(&*self.store, basis)? else {
            return Ok(None);
        };
        let Some(approved) = pr.approved.as_ref() else {
            return Ok(None);
        };
        let current = pr.approval.as_deref() == Some(approved.id.as_str());
        let Some(merge) = approved
            .merge
            .clone()
            .filter(|_| current && approved.plan.is_none())
        else {
            return Ok(None);
        };
        if run_read(&*self.store, &approved.id)?.is_some() {
            return Ok(None);
        }
        // the token first, so that a claim always has one to give
        let what = format!("the read token of the root run of {}", pr.basis);
        let token = self.bounded(&what, self.github.run_token(&basis.repo));
        let token = token.await.map_err(|e| unavailable(format!("{e:#}")))?;
        let (plan, waiting) = split(&pr);
        let run = RunRecord {
            basis: pr.basis.clone(),
            approval: approved.id.clone(),
            head: pr.head.clone(),
            base: pr.base.clone(),
            base_sha: pr.base_sha.clone(),
            merge,
            plan,
            waiting,
            launcher: self.me.clone(),
            key: crate::receipts::new_request_id()?,
            execution: None,
            set: None,
        };
        if !run_put(&*self.store, &run, 0)? {
            return Ok(None);
        }
        let start = self.executor.start_root(&run.approval, &run.key, &token);
        let id = start.await.map_err(|e| unavailable(format!("{e:#}")))?;
        Ok(Some(format!(
            "{}: started the root run {id} of approval {} on the merge commit {}",
            run.basis, run.approval, run.merge
        )))
    }
}
