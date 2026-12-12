//! The `IaC` runner, and what it is asked of a stack and of a root.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::staging::Outside;

use super::{EnvSecret, Labelled, Logged, Result};

/// The stack's required variables, stored in the bundle for replay and destroy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackInputs {
    pub name: String,
    /// Each service image pinned by digest.
    pub images: BTreeMap<String, String>,
    /// Each asset bundle by digest in a bundle; the local directory it was
    /// pulled into in the request that runs it.
    pub assets: BTreeMap<String, String>,
    /// The commit SHA of each service, resolved at admission.
    pub refs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyRequest {
    /// Absolute time to interrupt a staging change. None for an operator import.
    pub stop_at: Option<Duration>,
    /// The `IaC` executable to run: the config's at apply, the bundle's at
    /// destroy and replay.
    pub binary: String,
    /// Which binary that executable is (`tofu`, `terraform`), as the
    /// bundle records it: what messages name and how its run is set up.
    pub iac: String,
    /// The execution's own work directory: nothing another execution
    /// writes is under it.
    pub work: PathBuf,
    /// The stack's root module, materialised from its bundle.
    pub dir: PathBuf,
    pub inputs: StackInputs,
    /// A new apply records the config's `env`. Replay and destroy use that copy.
    pub env: BTreeMap<String, String>,
    /// The bundle's `env_secrets`, by variable, each read again for this
    /// run: their values go to the `IaC` process's environment alone, never
    /// into an import command or anything Sandcastle writes.
    pub secrets: BTreeMap<String, EnvSecret>,
    /// The run-local state files of the bundle's `read_state`, in its
    /// order, each the outputs only of a listed state read for this run
    /// ([`write_outputs`]): the stack's variable [`read_state::VARIABLE`].
    pub read_state: Vec<PathBuf>,
    /// The digest of the bundle it runs, which an import command names.
    pub bundle: String,
}

/// The stack's `sandcastle` output drives migrations, probes and the reported URLs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StackOutput {
    pub urls: BTreeMap<String, String>,
    /// The migration jobs to run after the apply, in order.
    pub migrate: Vec<String>,
    pub probes: Vec<Probe>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub url: String,
    /// Accepted HTTP statuses.
    pub status: Vec<u16>,
    /// A substring the body must hold.
    pub contains: Option<String>,
    /// How long the condition may take to hold, on the injected clock.
    pub timeout: Duration,
}

#[async_trait]
pub trait IacRunner: Send + Sync {
    /// Applies the stack; the output is the `IaC` run's, never that of a
    /// command that prints sensitive values (`tofu output -json`).
    async fn apply(&self, request: &ApplyRequest) -> Result<Logged<StackOutput>>;
    /// Destroys what the stack applied with the same module and inputs;
    /// returns the `IaC` run's output.
    async fn destroy(&self, request: &ApplyRequest) -> Result<String>;
    /// The resource addresses the staging's state still holds (none when it
    /// has no state), as the executable `binary`, of the binary `iac`
    /// (`tofu`, `terraform`), lists them.
    async fn state(&self, name: &str, binary: &str, iac: &str) -> Result<Vec<String>>;
    /// Returns each labelled resource missing from the staging's state and
    /// an import command that uses the same inputs as `request`. Match only
    /// managed resources of the right type in any module, by container id
    /// or Cloud Run service UID. A data source or a reused name proves
    /// nothing about ownership. Read the state directly without taking a
    /// lock or running any command that could print sensitive values.
    async fn outside(&self, request: &ApplyRequest, labelled: &[Labelled]) -> Result<Vec<Outside>>;
    /// The version the executable `binary` reports; an error when it cannot
    /// run.
    async fn version(&self, binary: &str) -> Result<String>;
    /// Removes the staging's state.
    async fn remove_state(&self, name: &str) -> Result<()>;
    /// Plans a long-lived root: `init`, then `plan` saved to
    /// `request.out`, in the root's own directory with the backend its own
    /// code declares, nothing overriding it; returns the run's output (a
    /// failure a [`crate::process::ToolFailed`] carrying it).
    async fn plan(&self, _request: &PlanRequest) -> Result<Logged<()>> {
        anyhow::bail!("this runner plans no root")
    }
    /// Applies the saved plan `request.out` of a long-lived root: `init`
    /// with the dependency lock file `request.lock` in place (the provider
    /// selections of planning), then `apply` of that plan, and no plan of
    /// its own, in the root's directory of a fresh copy of the checkout,
    /// with the backend its own code declares, nothing overriding it;
    /// returns the run's output (a failure a [`crate::process::ToolFailed`]
    /// carrying it). `lease` is asked right before that `apply`, after all
    /// that comes before it; it is not launched, and the answer none, once
    /// the run does not lead.
    async fn apply_plan(
        &self,
        _request: &PlanRequest,
        _lease: &dyn StillLeads,
    ) -> Result<Option<Logged<()>>> {
        anyhow::bail!("this runner applies no root")
    }
    /// Plans a long-lived root to see whether it drifted: as
    /// [`IacRunner::plan`], but no plan file is kept and the state's lock is
    /// not taken. Whether the plan has changes, by the tool's
    /// `-detailed-exitcode` (0 none, 2 changes; anything else is a
    /// [`ToolFailed`](crate::process::ToolFailed)), and its output.
    async fn drift(&self, _request: &PlanRequest) -> Result<Logged<bool>> {
        anyhow::bail!("this runner plans no drift")
    }
}

/// Whether the run that is about to change a root still holds its lease.
#[async_trait]
pub trait StillLeads: Send + Sync {
    async fn leads(&self) -> Result<bool>;
}

/// The release of the backend lock a dead start of Sandcastle left on the
/// state of a long-lived root, by the next run that is to use the root.
#[async_trait]
pub trait LeftLocks: Send + Sync {
    /// Looks for a lock on the state of `request`'s root, where its `init`
    /// wrote the backend down in the tool's data directory `data`: a dead
    /// start's is released; with `wait`, one of a start not yet shown dead
    /// is waited for, for a bounded time. Whether no lock is there now:
    /// `false` too when the place is not known.
    ///
    /// # Errors
    ///
    /// When the instance's Store fails, which tells whose a lock is.
    async fn free(&self, request: &PlanRequest, data: &Path, wait: bool) -> Result<bool>;
}

/// The plan of one long-lived root on a checkout of its merge commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRequest {
    /// The root's repository and name, as the config lists it.
    pub repo: String,
    pub root: String,
    /// The `IaC` executable: the config's binary, as a staging's apply runs.
    pub binary: String,
    /// Which binary that is (`tofu`, `terraform`).
    pub iac: String,
    /// The checkout of the merge commit: never written to. The tool runs in
    /// a copy of it under `work`, so a root's relative modules resolve as
    /// they do in the checkout.
    pub tree: PathBuf,
    /// The root's directory, inside `tree`.
    pub dir: PathBuf,
    /// Where the plan is saved (by a plan) or read (by an apply), outside
    /// `dir`.
    pub out: PathBuf,
    /// The dependency lock file of the plan, outside `dir`: a plan copies
    /// there the one `init` wrote (when it wrote one), an apply puts it in
    /// place before its `init` (when there is one).
    pub lock: PathBuf,
    /// The run's own scratch directory, outside the checkout: the tool's
    /// data directory and its plugins go there.
    pub work: PathBuf,
}
