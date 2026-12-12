//! Arguments fixed by the launcher for one staging execution.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use super::{execution_id, is_gcp};
use anyhow::Context;
use sandcastle::{
    gcp::{self, Execution, World},
    local::Local,
};
use sandcastle_core::{
    clock::{Clock, SystemClock},
    faults::Faults,
    ops::Converge,
};
use sandcastle_gcp::executor::{REPOS_VAR, TOKEN_VAR};
use sandcastle_local::{
    adapters::{DockerJobs, DockerRemnants, HttpProber, LocalExecutor, LocalState},
    process::identity,
    watchdog,
};

#[derive(clap::Args)]
pub(super) struct Args {
    #[arg(long)]
    settings: PathBuf,
    #[arg(long)]
    name: String,
    #[arg(long)]
    seq: u64,
    /// The key it was launched with: a reconciler finds it by its argv
    /// when its launcher died before recording it.
    #[arg(long)]
    launch: String,
    #[arg(long, hide = true)]
    soft_timeout_ms: u64,
    #[arg(long, hide = true)]
    hard_timeout_ms: Option<u64>,
}

impl Args {
    pub(super) async fn run(self) -> anyhow::Result<()> {
        let started = SystemClock.now();
        let Self {
            settings,
            name,
            seq,
            launch,
            soft_timeout_ms,
            hard_timeout_ms,
        } = self;
        let name = name.as_str();
        let soft_timeout = Duration::from_millis(soft_timeout_ms);
        let hard_timeout = hard_timeout_ms.map(Duration::from_millis);
        let _watchdog = hard_timeout
            .map(|hard| {
                watchdog::arm(Arc::new(SystemClock), started + hard, || {
                    std::process::exit(124)
                })
            })
            .transpose()?;
        let settings = std::path::absolute(settings)?;
        if is_gcp(&settings) {
            return converge_gcp(&settings, name, seq, launch, soft_timeout).await;
        }
        hard_timeout.context("missing local staging hard timeout")?;
        let local = Local::load(&settings)?;
        let (builder, iac, binaries) = (local.buildx(), local.tofu(&settings), local.binaries()?);
        let executor = LocalExecutor {
            launcher: local.launcher.clone(),
            exe: std::env::current_exe().context("the path of this binary")?,
            settings,
            logs: local.data.join("logs"),
        };
        let instance = local.instance();
        let converge = Converge {
            started,
            soft_timeout,
            secrets: local.env_secrets(),
            states: local.states(),
            registry: Arc::new(local.oci_registry()),
            builder: Arc::new(builder),
            jobs: Arc::new(DockerJobs {
                launcher: local.launcher.clone(),
                binary: "docker".into(),
                instance: instance.clone(),
            }),
            remnants: Arc::new(DockerRemnants {
                launcher: local.launcher.clone(),
                binary: "docker".into(),
                instance,
            }),
            iac: Arc::new(iac),
            binaries: Arc::new(binaries),
            prober: Arc::new(HttpProber::new()?),
            clock: Arc::new(SystemClock),
            work: local.data.join("work"),
            execution: identity(std::process::id())?,
            launch,
            // The local executor checks the process identity directly.
            renews: false,
            executor: Arc::new(executor),
            state: Arc::new(LocalState {
                state_dir: local.data.join("state"),
            }),
            faults: Faults::default(),
            settings: local.settings,
            store: local.store,
            github: local.github,
        };
        let result = converge.run(name, seq).await?;
        eprintln!("{name} seq {seq}: {:?} {:?}", result.status, result.error);
        Ok(())
    }
}

/// `converge` as an execution of the converge job: its name and GitHub
/// access from the environment Cloud Run gives it.
async fn converge_gcp(
    settings: &Path,
    name: &str,
    seq: u64,
    launch: String,
    soft_timeout: Duration,
) -> anyhow::Result<()> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let execution = Execution {
        soft_timeout,
        id: execution_id()?,
        token: var(TOKEN_VAR),
        repos: var(REPOS_VAR)
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect(),
        launch,
    };
    let world = World::google(settings)?;
    let result = gcp::converge(gcp::read(settings)?, &world, execution, name, seq).await?;
    eprintln!("{name} seq {seq}: {:?} {:?}", result.status, result.error);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use sandcastle_core::config::Limits;
    use sandcastle_local::process::SystemLauncher;

    #[test]
    fn local_staging_timeouts_reach_the_child_parser() {
        let executor = LocalExecutor {
            launcher: Arc::new(SystemLauncher),
            exe: "sandcastle".into(),
            settings: "settings.yaml".into(),
            logs: "logs".into(),
        };
        let limits = Limits {
            soft_timeout: Duration::from_mins(30),
            hard_timeout: Duration::from_hours(2),
            ..Limits::default()
        };
        let cmd = executor.command("demo", 1, "demo.1.1.k", &limits);
        let args = std::iter::once("sandcastle".to_owned()).chain(cmd.args);
        let crate::Command::Converge(args) = crate::Cli::try_parse_from(args).unwrap().command
        else {
            panic!("expected converge")
        };
        assert_eq!(args.soft_timeout_ms, 1_800_000);
        assert_eq!(args.hard_timeout_ms, Some(7_200_000));
    }
}
