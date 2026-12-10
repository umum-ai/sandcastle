//! The programs the tests run (the stand's scripts, `docker`, `gcloud`,
//! `tofu`) and the waits for an event, each under a limit.

use std::{future::Future, path::PathBuf, process::Stdio, time::Duration};

use anyhow::{Context, bail};
use tokio::{process::Command, time::Instant};

/// What a program printed and how it ended.
pub struct Ran {
    pub ok: bool,
    pub stdout: String,
    /// The program's name, its end and both its outputs, for a failure.
    pub told: String,
}

/// `program` with `args`, its input empty, killed when its wait ends.
pub fn command(program: &str, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

/// The repository's root, where its scripts are.
pub fn root() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

/// Runs `command`, for `limit` at most.
pub async fn run(limit: Duration, command: &mut Command) -> anyhow::Result<Ran> {
    let name = command.as_std().get_program().display().to_string();
    let out = tokio::time::timeout(limit, command.output())
        .await
        .with_context(|| format!("{name} did not end in {}s", limit.as_secs()))?
        .with_context(|| format!("{name} could not be run"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    Ok(Ran {
        ok: out.status.success(),
        told: format!("{name}: {}\n{stderr}\n{stdout}", out.status),
        stdout,
    })
}

/// The output of `command`, which must succeed.
pub async fn output(limit: Duration, command: &mut Command) -> anyhow::Result<String> {
    let ran = run(limit, command).await?;
    if !ran.ok {
        bail!("{}", ran.told);
    }
    Ok(ran.stdout)
}

/// Asks `seen` every `pause` until it answers `Ok`, for `limit` at most;
/// its `Err` is what it saw instead, told when the limit comes. `what` names
/// the event.
pub async fn until<T, F>(
    what: &str,
    limit: Duration,
    pause: Duration,
    mut seen: impl FnMut() -> F,
) -> anyhow::Result<T>
where
    F: Future<Output = anyhow::Result<Result<T, String>>>,
{
    let deadline = Instant::now() + limit;
    loop {
        let instead = match seen().await? {
            Ok(event) => return Ok(event),
            Err(instead) => instead,
        };
        if Instant::now() >= deadline {
            bail!(
                "expected {what} within {}s; got: {instead}",
                limit.as_secs()
            );
        }
        tokio::time::sleep(pause).await;
    }
}
