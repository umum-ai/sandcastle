//! The records of root runs and their plan sets.
//!
//! Each plan set has its own root run: `roots/run/runs/<set id>`, written only
//! when absent by the pass that claims it ([`super::start`]), so a second
//! pass, concurrent or later, claims none and starts none, and two sets
//! ready at once each get theirs. The record holds what the run plans (the
//! roots of its set, as the approval selected them), the launch key and,
//! once the run took it, its lease. A root run that dies before its set is
//! saved is started again by a later pass under a new key, at most
//! [`STARTS`] starts in all ([`super::recovery`]); each start is an attempt
//! of its own, whose plans and lock files are kept under its number, and
//! the set saved names the attempt that saved it.

use serde::{Deserialize, Serialize};

use crate::{
    bundles::IacBinary,
    config::Root,
    store::{Store, StoreError},
};

use super::{
    RootPr,
    apply::ApplyView,
    keys::{LOCKS, PLAN_SETS, PLANS, ROOT_RUNS},
    lease::Leased,
};

/// How many starts a root run gets before its roots read failed.
pub const STARTS: u64 = 3;

/// The key of `root`'s plan file of the attempt `attempt` of the set `set`.
#[must_use]
pub fn plan_key(set: &str, attempt: u64, root: &str) -> String {
    format!("{PLANS}{set}/{attempt}/{root}")
}

/// The key of `root`'s dependency lock file of that attempt.
#[must_use]
pub fn lock_key(set: &str, attempt: u64, root: &str) -> String {
    format!("{LOCKS}{set}/{attempt}/{root}")
}

/// The record of a plan set's one root run: its journal and its lease.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    /// The id of the plan set it saves ([`set_id`]).
    pub id: String,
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
    /// How many admissions had taken each root of [`RunRecord::plan`] when
    /// it was claimed ([`super::lock::RootLock::taken`]): a set whose root
    /// another admission took since is stale, never applied.
    pub taken: Vec<u64>,
    /// The process that claimed its last start and that start's key.
    pub launcher: String,
    pub key: String,
    /// The execution holding its lease, once taken.
    pub execution: Option<String>,
    /// The plan set saved: the run ended, its lease released.
    pub set: Option<String>,
    /// The execution its last start returned, once recorded.
    #[serde(default)]
    pub started: Option<String>,
    /// When its launcher got an error for its last start, in seconds on the
    /// clock: whether an execution runs is then its launch key's to tell.
    pub unanswered: Option<u64>,
    /// When the execution last renewed its lease, in seconds on the clock;
    /// none where no lease is renewed ([`super::Holder::renews`]).
    pub renewed: Option<u64>,
    /// Its starts since it was claimed or started afresh (at most
    /// [`STARTS`]), and the number of its last start among all its starts
    /// ever, from 1: the attempt whose plans and lock files it writes.
    #[serde(default)]
    pub starts: u64,
    #[serde(default)]
    pub attempt: u64,
    /// Why its roots read failed: it died before it saved its set on each
    /// of its starts. An approval of the current id again starts it afresh.
    #[serde(default)]
    pub failed: Option<String>,
    /// The fault of the Store its last start ended on, where that could be
    /// written down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault: Option<String>,
}

impl Leased for RunRecord {
    fn read(store: &dyn Store, id: &str) -> Result<Option<(u64, Self)>, StoreError> {
        run_read(store, id)
    }

    fn put(&self, store: &dyn Store, _: &str, generation: u64) -> Result<bool, StoreError> {
        run_put(store, self, generation)
    }

    fn lease(&mut self) -> (&str, &mut Option<String>, &mut Option<u64>) {
        (&self.key, &mut self.execution, &mut self.renewed)
    }

    /// One that gave up, or waits for its start afresh, keeps the key of
    /// its last start, which takes nothing any more.
    fn open(&self) -> bool {
        self.set.is_none() && self.failed.is_none() && self.starts > 0
    }

    fn crashed(&mut self, fault: &StoreError) {
        self.fault = Some(fault.to_string());
    }
}

/// The plans a root run saved on a merge commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanSet {
    /// [`set_id`] of the approval, the merge commit and its roots.
    pub id: String,
    pub approval: String,
    pub merge: String,
    pub roots: Vec<RootPlan>,
    /// Exactly the `IaC` binary the plans were made with, as
    /// [`crate::binaries::Binaries::exact`] finds it again for their apply;
    /// none when the run had no binary (every plan failed).
    pub binary: Option<IacBinary>,
    /// Its apply, as a pass last published it on the PR's record; none in
    /// the set the run saved, and until an approver applies it.
    pub apply: Option<ApplyView>,
    /// The attempt of its root run that saved it: its plans and lock files
    /// are that attempt's ([`plan_key`]).
    #[serde(default)]
    pub attempt: u64,
}

impl PlanSet {
    /// Whether every plan of the set was made: else it has nothing to apply.
    #[must_use]
    pub fn applicable(&self) -> bool {
        self.roots.iter().all(|r| r.ok)
    }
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

/// The root run of the plan set `id` and its generation, if claimed.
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
    let key = format!("{ROOT_RUNS}{}", run.id);
    let value = serde_json::to_vec(run).expect("a record serializes");
    match store.put(&key, &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// The plan set saved under `id`, if any.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub(super) fn saved_set(store: &dyn Store, id: &str) -> Result<Option<PlanSet>, StoreError> {
    let key = format!("{PLAN_SETS}{id}");
    let Some(record) = store.get(&key)? else {
        return Ok(None);
    };
    let set =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    Ok(Some(set))
}

/// The id of the plan set of `roots` under `approval` on `merge`.
///
/// Each root was taken by `taken` admissions when planned: the id is the
/// first 16 hex of SHA-256 over the four, so each set of an approval has
/// its own, and a root planned again after another PR's hold of it ended
/// gets a new one.
#[must_use]
pub fn set_id(approval: &str, merge: &str, roots: &[String], taken: &[u64]) -> String {
    let taken: Vec<String> = taken.iter().map(u64::to_string).collect();
    let text = format!(
        "plan-set\n{approval}\n{merge}\n{}\n{}\n",
        roots.join(","),
        taken.join(",")
    );
    super::hex16(&text)
}

/// Whether every upstream root of `root` in `pr`'s selection is applied, by
/// the sets on its record: so for a root with none, which the first set
/// holds.
#[must_use]
pub(super) fn upstream_applied(pr: &RootPr, root: &Root) -> bool {
    let applied = |name: &String| {
        let sets = pr.approved.iter().flat_map(|a| &a.sets);
        let views = sets.filter_map(|s| s.apply.as_ref());
        views
            .flat_map(|v| &v.roots)
            .any(|r| &r.root == name && r.state == super::ApplyState::Applied)
    };
    (root.depends_on.iter())
        .filter(|u| pr.roots.contains(u))
        .all(applied)
}

/// The selected roots of `pr` that wait for an upstream root's apply, each
/// with the upstream roots it waits for, those in no set of its record.
#[must_use]
pub(super) fn waiting(pr: &RootPr) -> Vec<(String, Vec<String>)> {
    let sets: Vec<&PlanSet> = pr.approved.iter().flat_map(|a| &a.sets).collect();
    (pr.defined.iter())
        .filter(|root| {
            !sets
                .iter()
                .any(|s| s.roots.iter().any(|r| r.root == root.name))
        })
        .filter_map(|root| {
            let upstream: Vec<String> = (root.depends_on.iter())
                .filter(|u| pr.roots.contains(u))
                .cloned()
                .collect();
            (!upstream.is_empty()).then(|| (root.name.clone(), upstream))
        })
        .collect()
}
