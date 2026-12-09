//! The executions of long-lived roots on the local adapter.
//!
//! `sandcastle root-run` plans a plan set's roots on its PR's merge commit,
//! `sandcastle root-apply` applies its saved plans, `sandcastle drift-run`
//! plans every root for drift.

use std::{collections::BTreeMap, path::Path, sync::Arc};

use anyhow::Context as _;
use sandcastle_core::providers::GitHub;
use sandcastle_local::process::identity;

use super::Local;

/// `root-run`: the root run of the plan set `run`, on the local adapter.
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
    match put_together(settings, run, launch)?.run(run).await? {
        Some(_) => eprintln!("root run of the plan set {run}: saved"),
        None => eprintln!("root run of the plan set {run}: its lease is not this start's"),
    }
    Ok(())
}

/// `root-apply`: the apply run of the plan set `run`, as `root-run`.
///
/// # Errors
///
/// As [`run`].
pub async fn apply(settings: &Path, run: &str, launch: String) -> anyhow::Result<()> {
    if put_together(settings, run, launch)?.apply(run).await? {
        eprintln!("apply run of the plan set {run}: ended");
    } else {
        eprintln!("apply run of the plan set {run}: its lease is not this start's");
    }
    Ok(())
}

/// `drift-run`: the drift run `run`, as `root-run`, with a token per
/// repository.
///
/// # Errors
///
/// As [`run`].
pub async fn drift(settings: &Path, run: &str, launch: String) -> anyhow::Result<()> {
    let settings = std::path::absolute(settings)?;
    let tokens = std::env::var(sandcastle_local::adapters::DRIFT_TOKENS)
        .context("the drift run's tokens are not in its environment")?;
    let tokens: BTreeMap<String, String> =
        serde_json::from_str(&tokens).context("the drift run's tokens")?;
    let local = Local::load_reading(&settings, "", "")?;
    let mut github: BTreeMap<String, Arc<dyn GitHub>> = BTreeMap::new();
    for (repo, token) in tokens {
        let reading = Local::load_reading(&settings, &token, &repo)?.github;
        github.insert(repo, reading);
    }
    let drift = sandcastle_core::roots::DriftExecution {
        iac: Arc::new(local.tofu(&settings)),
        binaries: Arc::new(local.binaries()?),
        work: local.data.join("work"),
        execution: identity(std::process::id())?,
        launch,
        store: local.store,
        github,
    };
    if drift.run(run).await? {
        eprintln!("drift plan {run}: ended");
    } else {
        eprintln!("drift plan {run}: its lease is not this start's");
    }
    Ok(())
}

/// The run of the plan set `run` as its record names its PR.
fn put_together(
    settings: &Path,
    run: &str,
    launch: String,
) -> anyhow::Result<sandcastle_core::roots::RootRun> {
    let settings = std::path::absolute(settings)?;
    let token = std::env::var(sandcastle_local::adapters::RUN_TOKEN)
        .context("the root run's token is not in its environment")?;
    let store = Local::load_reading(&settings, &token, "")?.store;
    let record = sandcastle_core::roots::run_read(&*store, run)?;
    let (_, record) = record.with_context(|| format!("no root run of the plan set {run}"))?;
    let repo = sandcastle_core::basis::Basis::parse(&record.basis)
        .map_err(|e| anyhow::anyhow!(e.message))?
        .repo;
    let local = Local::load_reading(&settings, &token, &repo)?;
    Ok(sandcastle_core::roots::RootRun {
        iac: Arc::new(local.tofu(&settings)),
        binaries: Arc::new(local.binaries()?),
        work: local.data.join("work"),
        execution: identity(std::process::id())?,
        launch,
        faults: sandcastle_core::faults::Faults::default(),
        settings: local.settings,
        store: local.store,
        github: local.github,
    })
}
