//! The executions of long-lived roots on the `gcp` adapter: `root-run`,
//! `root-apply` and `drift-run`, each an execution of the roots job, as the
//! roots identity.
//!
//! Each reads the settings and opens no other secret, reads GitHub with the
//! token of its environment alone, and takes its plans, lock files and the
//! identity of their binary from the Store: no two of them share a
//! directory. The `tofu` it runs is the plain one: the state backend is the
//! one the root's own code declares. It runs under a user name that names
//! the start ([`super::user`]), and the lock a dead start left on a root's
//! state is released before the root is used ([`RootLocks`]).

use std::{collections::BTreeMap, future::ready, sync::Arc};

use anyhow::Context as _;
use sandcastle_core::{
    again,
    basis::Basis,
    config::{GcpCloud, Settings},
    providers::GitHub,
    roots::{DriftExecution, Holder, RootRun, run_read, user},
    store::Store,
};
use sandcastle_gcp::root_locks::RootLocks;
use sandcastle_github::HttpGitHub;
use sandcastle_iac::Tofu;

use super::{
    World,
    converge::{binaries, runner},
};

/// The `tofu` of the start `launch`, its container's user renamed after it:
/// no tool ran before.
fn tofu(
    world: &World,
    gcp: &GcpCloud,
    store: &Arc<dyn Store>,
    launch: &str,
) -> anyhow::Result<Tofu> {
    world.passwd.rename(&user(launch))?;
    Ok(Tofu {
        left_locks: Some(Arc::new(RootLocks {
            base: world.apis.storage.clone(),
            credentials: world.credentials.clone(),
            store: store.clone(),
            executor: Arc::new(world.executor(gcp, store.clone(), None)),
            clock: world.clock.clone(),
        })),
        ..runner(world, gcp, &world.work).tofu
    })
}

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

/// `root-run`: the root run of the plan set `run` in `world`, as the
/// execution `me` (its name and launch key), reading the PR's repository
/// with `token`: the id of the set it saved, `None` when its lease is not
/// this start's.
///
/// # Errors
///
/// When the settings have no `cloud.gcp`, the container's user cannot be
/// renamed, or the Store fails.
pub async fn root_plan(
    settings: Settings,
    world: &World,
    me: (String, String),
    run: &str,
    token: String,
) -> anyhow::Result<Option<String>> {
    let root = root_run(settings, world, me, run, token).await?;
    Ok(root.run(run).await?)
}

/// `root-apply`: the apply run of the plan set `run`, as [`root_plan`], a
/// fault of the Store waited out from its first read: whether it ended.
///
/// # Errors
///
/// As [`root_plan`].
pub async fn root_apply(
    settings: Settings,
    world: &World,
    me: (String, String),
    run: &str,
    token: String,
) -> anyhow::Result<bool> {
    let applying = async {
        let root = root_run(settings, world, me, run, token).await?;
        Ok(root.apply(run).await?)
    };
    again::bearing(world.clock.clone(), applying).await
}

/// The run of the plan set `run`, whose record names the repository `token`
/// reads.
async fn root_run(
    settings: Settings,
    world: &World,
    me: (String, String),
    run: &str,
    token: String,
) -> anyhow::Result<RootRun> {
    let gcp = settings.gcp()?.clone();
    let store = world.bucket(&gcp.store_bucket);
    let record = || ready(run_read(&*store, run));
    let record = again::stored("reading the root run's record", record).await?;
    let (_, record) = record.with_context(|| format!("no root run of the plan set {run}"))?;
    let repo = Basis::parse(&record.basis)
        .map_err(|e| anyhow::anyhow!(e.message))?
        .repo;
    let github = HttpGitHub::new(&settings.github.url).with_token(Some(token), vec![repo]);
    Ok(RootRun {
        github: Arc::new(github),
        iac: Arc::new(tofu(world, &gcp, &store, &me.1)?),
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
/// When the settings have no `cloud.gcp`, or the container's user cannot be
/// renamed.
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
        iac: Arc::new(tofu(world, gcp, &store, &me.1)?),
        binaries: Arc::new(binaries(world, settings, &world.work)),
        work: world.work.join("work"),
        me: holder(world, gcp, &store, me),
        store,
    })
}
