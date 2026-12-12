//! `converge` on the `gcp` adapter: one execution of the converge job.
//!
//! It does not act as the App: it reads GitHub with the token `serve` minted
//! for the repositories of the seq it was launched for, given in its
//! environment, and can read separate image credentials. Its state is in the state bucket
//! (`GcsTofu`), its lock records there (`GcsState`), its images built by the
//! configured executor, its remnants the labelled Cloud Run services and jobs, its
//! migrations executions of Cloud Run jobs.

use std::{path::Path, sync::Arc};

use sandcastle_core::{
    binaries::{self, Binaries},
    config::{GcpCloud, Settings},
    ops::Converge,
    staging::ResultBlock,
};
use sandcastle_gcp::{jobs::CloudRunJobs, remnants::CloudRunServices};
use sandcastle_github::HttpGitHub;
use sandcastle_iac::{Tofu, gcs::GcsTofu};

use super::World;

/// What Cloud Run gives one execution: its name and its GitHub access.
pub struct Execution {
    /// Its own name (`CLOUD_RUN_EXECUTION`), as `CloudRun::start` returned
    /// and recorded it.
    pub id: String,
    pub soft_timeout: std::time::Duration,
    /// The token it reads GitHub with; none for a destroy.
    pub token: Option<String>,
    /// The repositories the token reads, `owner/name`.
    pub repos: Vec<String>,
    /// The key it was launched with (`--launch`).
    pub launch: String,
}

/// Runs the execution `execution` of the staging `name` at `seq` on
/// `settings` in `world`: its result.
///
/// # Errors
///
/// When the settings have no `cloud.gcp`, or the run fails as
/// [`Converge::run`] does (another execution holds the lease among them).
pub async fn converge(
    settings: Settings,
    world: &World,
    execution: Execution,
    name: &str,
    seq: u64,
) -> anyhow::Result<ResultBlock> {
    let gcp = settings.gcp()?.clone();
    let store = world.bucket(&gcp.store_bucket);
    let github = HttpGitHub::new(&settings.github.url).with_token(execution.token, execution.repos);
    let work = &world.work;
    let converge = Converge {
        secrets: Arc::new(world.secrets(&gcp)),
        states: Arc::new(world.states(&gcp, true)),
        registry: Arc::new(world.assets(&gcp)),
        builder: world.builders(&settings)?,
        jobs: Arc::new(CloudRunJobs::new(
            &world.apis,
            (&gcp.project, &gcp.region),
            &gcp.instance,
            world.credentials.clone(),
            world.clock.clone(),
        )),
        remnants: Arc::new(world.remnants(&gcp)),
        iac: Arc::new(runner(world, &gcp, work)),
        binaries: Arc::new(binaries(world, &settings, work)),
        prober: world.prober.clone(),
        clock: world.clock.clone(),
        work: work.join("work"),
        execution: execution.id,
        soft_timeout: execution.soft_timeout,
        started: world.clock.now(),
        launch: execution.launch,
        // Cloud Run may report an execution ended and still run its container
        renews: true,
        executor: Arc::new(world.executor(&gcp, store.clone(), None)),
        state: Arc::new(world.state(&gcp)),
        faults: world.faults.clone(),
        settings: Arc::new(settings),
        store,
        github: Arc::new(github),
    };
    converge.run(name, seq).await
}

impl World {
    pub(super) fn remnants(&self, gcp: &GcpCloud) -> CloudRunServices {
        CloudRunServices::new(
            &self.apis.run,
            (&gcp.project, &gcp.region),
            (&gcp.instance, &gcp.deployer_account),
            self.credentials.clone(),
            self.clock.clone(),
        )
    }
}

/// The `IaC` runner on the state bucket of `gcp`, its scratch space under
/// `work` (`state/`, `plugins/`).
pub(super) fn runner(world: &World, gcp: &GcpCloud, work: &Path) -> GcsTofu {
    GcsTofu {
        tofu: Tofu {
            clock: world.clock.clone(),
            launcher: world.launcher.clone(),
            state_dir: work.join("state"),
            plugin_cache: work.join("plugins"),
            settings: world.settings_path.clone(),
            left_locks: None,
        },
        bucket: gcp.state_bucket.clone(),
        objects: world.bucket(&gcp.state_bucket),
        scratch: work.join("state"),
    }
}

/// The `IaC` binaries of `settings`, kept under `work` (`iac/`).
pub(super) fn binaries(world: &World, settings: &Settings, work: &Path) -> Binaries {
    Binaries {
        dir: work.join("iac"),
        source: settings.iac_releases.clone(),
        terraform_source: settings.terraform_releases.clone(),
        platform: binaries::platform(),
        shipped: world.tofu.clone(),
        fetch: world.fetch.clone(),
        clock: world.clock.clone(),
    }
}
