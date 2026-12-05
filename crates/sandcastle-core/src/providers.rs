//! The provider traits (PRD §8) the core needs in this milestone. An adapter
//! implements them (`sandcastle-local`, `sandcastle-github`, `sandcastle-iac`);
//! the acceptance tests give each a double.

use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

pub type Result<T> = anyhow::Result<T>;

/// What a tool run gave, with its whole output (stdout, then stderr). A run
/// that fails returns a [`crate::process::ToolFailed`] carrying its output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logged<T> {
    pub value: T,
    pub output: String,
}

/// The part of GitHub the core reads.
#[async_trait]
pub trait GitHub: Send + Sync {
    async fn default_branch(&self, repo: &str) -> Result<String>;
    /// The commit SHA of a branch or a SHA; `None` when it does not resolve.
    async fn resolve(&self, repo: &str, reference: &str) -> Result<Option<String>>;
    /// Writes the tree of `repo` at `sha` into the empty directory `dest`.
    async fn fetch(&self, repo: &str, sha: &str, dest: &std::path::Path) -> Result<()>;
}

/// Starts `converge` executions and tells whether one still lives.
#[async_trait]
pub trait Executor: Send + Sync {
    /// Launches one execution of `name` for `seq` with the launch key `key`;
    /// returns its id once it is launched. An id names that execution alone:
    /// never a later one that reuses its resources (a process id, say).
    async fn start(&self, name: &str, seq: u64, key: &str) -> Result<String>;
    /// Whether the execution (or the process of `serve` or `sandcastle
    /// reconcile`) `id` still lives, also one an earlier `serve` launched; one
    /// that ended or was killed does not.
    async fn alive(&self, id: &str) -> Result<bool>;
    /// The id of the execution launched with `key`, alive or dead, if one
    /// was launched: a launch whose launcher died before recording it is
    /// found, and counted, by its key.
    async fn launched(&self, key: &str) -> Result<Option<String>>;
}

/// The lock on a staging's IaC state, as its backend records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateLock {
    pub id: String,
    /// Grows with each write of the lock: a release names the one it read.
    pub generation: u64,
    /// The execution that holds it, as the adapter tells it from the lock's
    /// record (only an execution's identity writes a staging's state).
    pub holder: String,
}

/// The backend of the staging states (PRD §8 `StateBackend`).
#[async_trait]
pub trait StateBackend: Send + Sync {
    /// The lock held on the state of `name`, if one is.
    async fn lock(&self, name: &str) -> Result<Option<StateLock>>;
    /// Releases the lock of `name` only while it is still at `generation`;
    /// `false` when it changed or is gone.
    async fn release(&self, name: &str, generation: u64) -> Result<bool>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildRequest {
    pub name: String,
    pub seq: u64,
    pub service: String,
    /// The source tree at the pinned SHA.
    pub context: PathBuf,
    /// Relative to the context.
    pub dockerfile: String,
    /// Build arguments; never the commit SHA (PRD §9.3).
    pub args: BTreeMap<String, String>,
}

#[async_trait]
pub trait Builder: Send + Sync {
    /// Builds the image and returns the reference the stack runs it by.
    async fn build(&self, request: &BuildRequest) -> Result<Logged<String>>;
}

/// The inputs of the stack contract (PRD §9.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackInputs {
    pub name: String,
    pub images: BTreeMap<String, String>,
    pub assets: BTreeMap<String, String>,
    pub refs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyRequest {
    /// The stack's root module, from the stack repository at the recorded SHA.
    pub dir: PathBuf,
    pub inputs: StackInputs,
    /// The config's `env` (PRD §12).
    pub env: BTreeMap<String, String>,
}

/// The stack's `sandcastle` output (PRD §9.1).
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
    /// Applies the stack; the output is the IaC run's, never that of a
    /// command that prints sensitive values (`tofu output -json`).
    async fn apply(&self, request: &ApplyRequest) -> Result<Logged<StackOutput>>;
    /// Destroys what the stack applied with the same module and inputs;
    /// returns the IaC run's output.
    async fn destroy(&self, request: &ApplyRequest) -> Result<String>;
    /// The resource addresses the staging's state still holds (none when it
    /// has no state).
    async fn state(&self, name: &str) -> Result<Vec<String>>;
    /// Removes the staging's state.
    async fn remove_state(&self, name: &str) -> Result<()>;
}

/// What the stack may have left of a staging outside its state: the
/// containers of this instance labelled `sandcastle=<name>` (PRD §9.1).
#[async_trait]
pub trait Remnants: Send + Sync {
    async fn containers(&self, name: &str) -> Result<Vec<String>>;
}

/// Runs the migration jobs a stack declares (PRD §8 `Jobs`).
#[async_trait]
pub trait Jobs: Send + Sync {
    /// Runs the job `job` of the staging `name` to its end and returns its
    /// exit status and whole output; an error only when it could not run.
    async fn run(&self, name: &str, job: &str) -> Result<JobRun>;
}

/// A migration job run to its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRun {
    /// The exit code; `None` when a signal ended the job.
    pub code: Option<i32>,
    /// stdout, then stderr.
    pub output: String,
}

pub struct ProbeResponse {
    pub status: u16,
    pub body: String,
}

/// One HTTP GET of a probe's URL.
#[async_trait]
pub trait Prober: Send + Sync {
    async fn get(&self, url: &str) -> Result<ProbeResponse>;
}
