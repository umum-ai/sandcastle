//! Launching tools as child processes. A child stays in this process's group,
//! so that `stack-down` ends it together with `serve`.

use std::{fs::OpenOptions, path::Path, process::Stdio};

use async_trait::async_trait;
use sandcastle_core::process::{Cmd, Launcher, Output};
use tokio::process::Command;

pub struct SystemLauncher;

fn command(cmd: &Cmd) -> Command {
    let mut command = Command::new(&cmd.program);
    command.args(&cmd.args).envs(&cmd.env).stdin(Stdio::null());
    if let Some(dir) = &cmd.dir {
        command.current_dir(dir);
    }
    command
}

#[async_trait]
impl Launcher for SystemLauncher {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        let output = command(cmd)
            .output()
            .await
            .map_err(|e| anyhow::anyhow!("starting {}: {e}", cmd.program.display()))?;
        Ok(Output {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    async fn spawn(&self, cmd: &Cmd, log: &Path) -> anyhow::Result<()> {
        if let Some(dir) = log.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let log = OpenOptions::new().create(true).append(true).open(log)?;
        // Dropping the handle leaves the child running; tokio reaps it.
        command(cmd)
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .map_err(|e| anyhow::anyhow!("starting {}: {e}", cmd.program.display()))?;
        Ok(())
    }
}
