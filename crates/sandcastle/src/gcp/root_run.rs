//! The executions of long-lived roots on the `gcp` adapter: `root-run`,
//! `root-apply` and `drift-run`, each an execution of the roots job, as the
//! roots identity.
//!
//! Each reads the settings and opens no other secret, reads GitHub with the
//! token of its environment alone, and takes its plans, lock files and the
//! identity of their binary from the Store: no two of them share a
//! directory. The `tofu` it runs is the plain one: the state backend is the
//! one the root's own code declares.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::Context as _;
use sandcastle_core::{
    basis::Basis,
    config::{GcpCloud, Settings},
    providers::GitHub,
    roots::{DriftExecution, Holder, RootRun, run_read},
    store::Store,
};
use sandcastle_github::HttpGitHub;

use super::{
    World,
    converge::{binaries, runner},
};

/// This execution, named `execution` and launched as `launch`.
fn holder(
    world: &World,
    gcp: &GcpCloud,
    store: &Arc<dyn Store>,
    (execution, launch): (String, String),
) -> Holder {
    Holder {
        execution,
        launch,
        // Cloud Run may report an execution ended and still run its container
        renews: true,
        clock: world.clock.clone(),
        executor: Arc::new(world.executor(gcp, store.clone(), None)),
    }
}

/// The root run or apply run of the plan set `run` in `world`, as the
/// execution `me` (its name and launch key), reading the PR's repository
/// with `token`.
///
/// # Errors
///
/// When the settings have no `cloud.gcp`, or the run's record cannot be
/// read.
pub fn root_run(
    settings: Settings,
    world: &World,
    me: (String, String),
    run: &str,
    token: String,
) -> anyhow::Result<RootRun> {
    let gcp = settings.gcp()?.clone();
    let store = world.bucket(&gcp.store_bucket);
    let record = run_read(&*store, run)?;
    let (_, record) = record.with_context(|| format!("no root run of the plan set {run}"))?;
    let repo = Basis::parse(&record.basis)
        .map_err(|e| anyhow::anyhow!(e.message))?
        .repo;
    let github = HttpGitHub::new(&settings.github.url).with_token(Some(token), vec![repo]);
    Ok(RootRun {
        github: Arc::new(github),
        iac: Arc::new(runner(world, &gcp, &world.work).tofu),
        binaries: Arc::new(binaries(world, &settings, &world.work)),
        work: world.work.join("work"),
        me: holder(world, &gcp, &store, me),
        faults: world.faults.clone(),
        settings: Arc::new(settings),
        store,
    })
}

/// The drift run in `world`, as the execution `me`, reading each repository
/// of `tokens` with its own.
///
/// # Errors
///
/// When the settings have no `cloud.gcp`.
pub fn drift_run(
    settings: &Settings,
    world: &World,
    me: (String, String),
    tokens: BTreeMap<String, String>,
) -> anyhow::Result<DriftExecution> {
    let gcp = settings.gcp()?;
    let store = world.bucket(&gcp.store_bucket);
    let reading = |(repo, token): (String, String)| {
        let github = HttpGitHub::new(&settings.github.url);
        let github = github.with_token(Some(token), vec![repo.clone()]);
        (repo, Arc::new(github) as Arc<dyn GitHub>)
    };
    Ok(DriftExecution {
        github: tokens.into_iter().map(reading).collect(),
        iac: Arc::new(runner(world, gcp, &world.work).tofu),
        binaries: Arc::new(binaries(world, settings, &world.work)),
        work: world.work.join("work"),
        me: holder(world, gcp, &store, me),
        store,
    })
}
