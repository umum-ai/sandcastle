//! Launching the tools the adapters drive (`buildx`, `tofu`, `sandcastle
//! converge`), behind a trait so that their unit tests record the command
//! instead of running it.

use std::{collections::BTreeMap, path::PathBuf};

use async_trait::async_trait;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cmd {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Added to the environment the process inherits.
    pub env: BTreeMap<String, String>,
    /// Removed from the environment the process inherits, before `env` is
    /// added.
    pub unset: Vec<String>,
    pub dir: Option<PathBuf>,
}

impl Cmd {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn args<I: IntoIterator<Item = S>, S: Into<String>>(mut self, args: I) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct Output {
    /// The exit code; `None` when a signal ended the tool.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    #[must_use]
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    /// The whole output: stdout, then stderr.
    #[must_use]
    pub fn combined(&self) -> String {
        let sep = if self.stdout.is_empty() || self.stdout.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        format!("{}{sep}{}", self.stdout, self.stderr)
    }

    /// The output, or a [`ToolFailed`] naming the command with its whole
    /// output.
    ///
    /// # Errors
    ///
    /// When the command did not succeed: a `ToolFailed` naming it, with its
    /// output.
    pub fn check(self, what: &str) -> anyhow::Result<Self> {
        if self.success() {
            return Ok(self);
        }
        Err(ToolFailed {
            message: format!("{what} failed"),
            output: self.combined(),
        }
        .into())
    }
}

/// A tool run that failed, with its whole output (stdout, then stderr): the
/// core keeps the output and shows its end as the failure's excerpt.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ToolFailed {
    pub message: String,
    pub output: String,
}

#[async_trait]
pub trait Launcher: Send + Sync {
    /// Runs the command to its end and captures its output. The tool dies
    /// with the process that runs it (as on a lost node), also when that one
    /// is killed.
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output>;
    /// Starts the command in the background, its output appended to `log`;
    /// returns its id, taken while the launcher still owns the child, so a
    /// child that ended at once has one too. It outlives the process that
    /// started it.
    async fn spawn(&self, cmd: &Cmd, log: &std::path::Path) -> anyhow::Result<String>;
}
