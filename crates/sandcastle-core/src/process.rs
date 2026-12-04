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
    pub dir: Option<PathBuf>,
}

impl Cmd {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            ..Self::default()
        }
    }

    pub fn args<I: IntoIterator<Item = S>, S: Into<String>>(mut self, args: I) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct Output {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    /// The output, or an error naming the command with the end of its stderr.
    pub fn check(self, what: &str) -> anyhow::Result<Self> {
        if self.success {
            return Ok(self);
        }
        let lines: Vec<&str> = self.stderr.trim_end().lines().collect();
        let tail = lines[lines.len().saturating_sub(20)..].join("\n");
        anyhow::bail!("{what} failed: {tail}")
    }
}

#[async_trait]
pub trait Launcher: Send + Sync {
    /// Runs the command to its end and captures its output.
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output>;
    /// Starts the command in the background, its output appended to `log`.
    async fn spawn(&self, cmd: &Cmd, log: &std::path::Path) -> anyhow::Result<()>;
}
