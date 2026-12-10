//! The executions of long-lived roots on the local adapter.
//!
//! `sandcastle root-run` plans a plan set's roots on its PR's merge commit,
//! `sandcastle root-apply` applies its saved plans, `sandcastle drift-run`
//! plans every root for drift. Each opens nothing of the secret area.

use std::{collections::BTreeMap, path::Path, sync::Arc};

use anyhow::Context as _;
use sandcastle_core::{
    clock::SystemClock,
    providers::GitHub,
    roots::{DriftExecution, Holder, RootRun},
};
use sandcastle_local::{adapters::LocalExecutor, process::identity};

use super::Local;

/// This process, launched as `launch` on the instance settings `settings`.
fn holder(local: &Local, settings: &Path, launch: String) -> anyhow::Result<Holder> {
    Ok(Holder {
        execution: identity(std::process::id())?,
        launch,
        // the end of a process is its proof of death
        renews: false,
        clock: Arc::new(SystemClock),
        executor: Arc::new(LocalExecutor {
            launcher: local.launcher.clone(),
            exe: std::env::current_exe().context("the path of this binary")?,
            settings: settings.to_path_buf(),
            logs: local.data.join("logs"),
        }),
    })
}

/// The root run or apply run of the plan set `run`, reading its PR's
/// repository with `token`.
///
/// # Errors
///
/// When the settings or the run's record cannot be read.
pub fn root_run(
    settings: &Path,
    run: &str,
    launch: String,
    token: &str,
) -> anyhow::Result<RootRun> {
    let store = Local::load_reading(settings, token, "")?.store;
    let record = sandcastle_core::roots::run_read(&*store, run)?;
    let (_, record) = record.with_context(|| format!("no root run of the plan set {run}"))?;
    let repo = sandcastle_core::basis::Basis::parse(&record.basis)
        .map_err(|e| anyhow::anyhow!(e.message))?
        .repo;
    let local = Local::load_reading(settings, token, &repo)?;
    Ok(RootRun {
        me: holder(&local, settings, launch)?,
        iac: Arc::new(local.tofu(settings)),
        binaries: Arc::new(local.binaries()?),
        work: local.data.join("work"),
        faults: sandcastle_core::faults::Faults::default(),
        settings: local.settings,
        store: local.store,
        github: local.github,
    })
}

/// The drift run, reading each repository of `tokens` with its own.
///
/// # Errors
///
/// As [`root_run`].
pub fn drift_run(
    settings: &Path,
    launch: String,
    tokens: BTreeMap<String, String>,
) -> anyhow::Result<DriftExecution> {
    let local = Local::load_reading(settings, "", "")?;
    let mut github: BTreeMap<String, Arc<dyn GitHub>> = BTreeMap::new();
    for (repo, token) in tokens {
        let reading = Local::load_reading(settings, &token, &repo)?.github;
        github.insert(repo, reading);
    }
    Ok(DriftExecution {
        me: holder(&local, settings, launch)?,
        iac: Arc::new(local.tofu(settings)),
        binaries: Arc::new(local.binaries()?),
        work: local.data.join("work"),
        store: local.store,
        github,
    })
}
