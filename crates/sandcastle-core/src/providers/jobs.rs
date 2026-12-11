//! Migration jobs run after apply, in the order the stack declares.

use anyhow::Result;
use async_trait::async_trait;

/// A migration can run again after a crash. The job must guard its own
/// changes with a lock and a migration history.
#[async_trait]
pub trait Jobs: Send + Sync {
    /// Runs the job `job` of the staging `name` to its end and returns its
    /// exit status and whole output; an error only when it could not run.
    async fn run(&self, name: &str, job: &str) -> Result<JobRun>;
}

/// A migration job run to its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRun {
    pub exit: Exit,
    /// Its output: stdout, then stderr, on the local adapter; its log lines
    /// on `gcp`.
    pub output: String,
}

/// How a migration job ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// Its exit code (0: it succeeded).
    Code(i32),
    /// A signal ended it (the local adapter's container).
    Signal,
    /// It failed, and its platform reports no exit code.
    NoCode,
    /// It was cancelled.
    Cancelled,
}
