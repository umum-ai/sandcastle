//! Where the roots' records are in the Store, parted by who writes them.
//!
//! All but a PR's reply (`replies/`, which no execution writes) begin with
//! [`RECORDS`], which no record of a staging does: no name of a staging
//! holds a `/`. Under [`RUNS`] is what an execution of the roots writes: its
//! lease and its outcomes, plan sets, saved plans, lock files and outputs.
//! The rest only the service writes: the PRs and their approvals, the
//! admissions of applies, the holds and unlocks, and the drift reported. On
//! Google Cloud the identities' rights are conditions on these two
//! beginnings (`bootstrap/gcp/roots.tf`).

/// The beginning of every record of the roots.
pub const RECORDS: &str = "roots/";
/// The beginning of the records the executions write.
pub const RUNS: &str = "roots/run/";

pub const ROOT_PRS: &str = "roots/prs/";
/// The admissions of applies, by plan set.
pub const ROOT_APPLIES: &str = "roots/applies/";
pub const ROOT_LOCKS: &str = "roots/holds/";
pub const ROOT_DRIFT: &str = "roots/drift/";

/// The marks of the runs' launches, by launch key.
pub const LAUNCHES: &str = "roots/launches/";

pub const ROOT_RUNS: &str = "roots/run/runs/";
pub const PLAN_SETS: &str = "roots/run/sets/";
/// The saved plan files: `<plan-set id>/<attempt>/<root>`.
pub const PLANS: &str = "roots/run/plans/";
/// The dependency lock files `init` wrote with them, as [`PLANS`]; absent
/// when it wrote none.
pub const LOCKS: &str = "roots/run/locks/";
/// The apply runs' leases and outcomes, by plan set.
pub const APPLY_RUNS: &str = "roots/run/applies/";
/// Each start's own record, by launch key: it stays when its run's record
/// names a later start.
pub const ROOT_STARTS: &str = "roots/run/starts/";
/// The record of the last drift run.
pub const DRIFT_RUN: &str = "roots/run/drift-run";
/// The outputs of the drift plans, `<run>/<root>`.
pub const DRIFT_PLANS: &str = "roots/run/drift-plans/";
/// The full outputs of plans and applies ([`crate::logs`]).
pub const OUTPUTS: &str = "roots/run/logs/";
