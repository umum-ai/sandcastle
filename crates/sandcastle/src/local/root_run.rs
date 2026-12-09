//! `sandcastle root-run`: the execution that plans a PR's roots on its
//! merge commit, on the local adapter.

use std::{path::Path, sync::Arc};

use anyhow::Context as _;
use sandcastle_core::clock::SystemClock;
use sandcastle_local::process::identity;

use super::Local;

/// `root-run`: the root run of the approval `run`, on the local adapter.
///
/// Roots do not run on Google Cloud yet. Its GitHub is the token of its
/// environment alone, reading the PR's repository; it opens nothing of the
/// secret area.
///
/// # Errors
///
/// When the token is not given, the settings or the run's record cannot be
/// read, or the Store fails.
pub async fn run(settings: &Path, run: &str, launch: String) -> anyhow::Result<()> {
    let settings = std::path::absolute(settings)?;
    let token = std::env::var(sandcastle_local::adapters::RUN_TOKEN)
        .context("the root run's token is not in its environment")?;
    let store = Local::load_reading(&settings, &token, "")?.store;
    let record = sandcastle_core::roots::run_read(&*store, run)?;
    let (_, record) = record.with_context(|| format!("no root run of approval {run}"))?;
    let repo = sandcastle_core::basis::Basis::parse(&record.basis)
        .map_err(|e| anyhow::anyhow!(e.message))?
        .repo;
    let local = Local::load_reading(&settings, &token, &repo)?;
    let root_run = sandcastle_core::roots::RootRun {
        iac: Arc::new(local.tofu(&settings)),
        binaries: Arc::new(local.binaries()?),
        clock: Arc::new(SystemClock),
        work: local.data.join("work"),
        execution: identity(std::process::id())?,
        launch,
        settings: local.settings,
        store: local.store,
        github: local.github,
    };
    match root_run.run(run).await? {
        Some(set) => eprintln!("root run of approval {run}: plan set {set}"),
        None => eprintln!("root run of approval {run}: its lease is not this start's"),
    }
    Ok(())
}
