//! `serve`, `reconcile` and `converge` on the `gcp` adapter.
//!
//! `serve` and `reconcile` start from the instance settings' `cloud.gcp`:
//! the Store on Cloud Storage, GitHub as the App (its secrets read from the
//! files Cloud Run mounts, `cloud.gcp.secrets`, the layout of
//! `sandcastle-local`'s secret area), executions on the converge job
//! (`CloudRun`, which mints each one's GitHub token), the selected image builder
//! and the state locks on the state bucket. Each is a process of its own
//! identity ([`Process`]), kept alive by its record in the Store.
//! `converge` ([`converge()`]) is one execution of the job: it reads GitHub
//! with a scoped service token and separate builder access; `remove`
//! ([`remove()`]) is another, the remover a pass launches when a removal is
//! owed (a pass here only judges: the service identity may not remove
//! images). [`root_plan()`], [`root_apply()`] and [`drift_run()`] are the executions of the
//! roots job. [`import()`] is a human's: it imports a service outside a
//! staging's state from the staging's recorded bundle. Asset
//! bundles are on Artifact Registry; migrations are executions of the
//! stack's Cloud Run jobs, their output read from Cloud Logging.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Context;
use sandcastle_core::{
    clock::{Clock, SystemClock},
    config::{GcpCloud, Settings},
    faults::Faults,
    ops::{Ops, Providers},
    process::Launcher,
    providers::{Fetch, Prober},
    store::Store,
};
use sandcastle_gcp::{
    Endpoints,
    assets::{ArtifactAssets, Tokens},
    build::CloudBuild,
    credentials::Credentials,
    executor::CloudRun,
    images::{ArtifactImages, PACKAGE},
    process::Process,
    read_state::GcsStates,
    secrets::SecretManager,
    state::GcsState,
    storage::GcsStore,
};
use sandcastle_local::{
    adapters::{HttpFetch, HttpProber, on_path},
    process::SystemLauncher,
};

use crate::{local::app_github, serve::Started};

mod converge;
mod import;
mod liveness;
mod passes;
mod remove;
mod root_run;
mod user;

pub use converge::{Execution, converge};
pub use import::import;
pub use liveness::awake;
pub use passes::{after_run, launching};
pub use remove::remove;
pub use root_run::{drift_run, root_apply, root_plan};
pub use user::Passwd;

/// Everything outside the product that the gcp adapter reaches.
pub struct World {
    pub apis: Endpoints,
    pub credentials: Arc<Credentials>,
    pub clock: Arc<dyn Clock>,
    /// Runs `tofu` in `converge`.
    pub launcher: Arc<dyn Launcher>,
    pub prober: Arc<dyn Prober>,
    /// Fetches the `IaC` binaries the image does not ship.
    pub fetch: Arc<dyn Fetch>,
    /// The `tofu` the image ships, if any.
    pub tofu: Option<PathBuf>,
    /// An execution's scratch space: its sources, `IaC` binaries and plugins.
    pub work: PathBuf,
    /// Who a run of the roots runs its tools as: renamed after its start.
    pub passwd: Passwd,
    /// The `--settings` path of the converge job's container.
    pub settings_path: String,
    /// Where an execution stops (fault injection, the tests').
    pub faults: Faults,
}

impl World {
    /// Google's APIs with the credentials of the environment
    /// (`GOOGLE_OAUTH_ACCESS_TOKEN`, else an ADC file, else the metadata server), the system's
    /// clock and processes; `settings` is the path both `serve` and the
    /// converge job read (the same secret, mounted at the same path).
    ///
    /// # Errors
    ///
    /// When an HTTP client cannot be made, or the ADC file named cannot be
    /// read.
    pub fn google(settings: &Path) -> anyhow::Result<Self> {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        Ok(Self {
            apis: Endpoints::google(),
            credentials: Arc::new(Credentials::from_env(clock.clone())?),
            clock,
            launcher: Arc::new(SystemLauncher),
            prober: Arc::new(HttpProber::new()?),
            fetch: Arc::new(HttpFetch::new()?),
            tofu: on_path("tofu"),
            work: std::env::temp_dir().join("sandcastle"),
            passwd: Passwd::own(),
            settings_path: settings.display().to_string(),
            faults: Faults::default(),
        })
    }

    /// The Store of `bucket`.
    fn bucket(&self, bucket: &str) -> Arc<dyn Store> {
        Arc::new(GcsStore::new(
            &self.apis.storage,
            bucket,
            self.credentials.clone(),
        ))
    }

    fn builders(&self, settings: &Settings) -> anyhow::Result<Arc<crate::builders::Catalog>> {
        let gcp = settings.gcp()?;
        crate::builders::Connections {
            instance: gcp.instance.clone(),
            github_api: settings.github.url.clone(),
            clock: self.clock.clone(),
            delivery: Arc::new(crate::builders::Direct),
            buildx: None,
            google: Some(crate::builders::Google {
                apis: self.apis.clone(),
                credentials: self.credentials.clone(),
            }),
            assets: Arc::new(self.asset_builder(gcp)),
            secrets: Arc::new(self.secrets(gcp)),
        }
        .compose(&settings.builder)
    }

    /// The adapter's asset exporter and reader for released claims.
    fn asset_builder(&self, gcp: &GcpCloud) -> CloudBuild {
        CloudBuild {
            base: self.apis.build.clone(),
            parent: format!("projects/{}/locations/{}", gcp.project, gcp.region),
            images: gcp.images_repository.clone(),
            builder: format!(
                "projects/{}/serviceAccounts/{}",
                gcp.project, gcp.builder_account
            ),
            source: self.bucket(&gcp.source_bucket),
            source_bucket: gcp.source_bucket.clone(),
            instance: gcp.instance.clone(),
            assets: Arc::new(self.assets(gcp)),
            secrets: Arc::new(self.secrets(gcp)),
            iam: self.apis.iam.clone(),
            token_secret: gcp.build_token_secret.clone(),
            credentials: self.credentials.clone(),
            clock: self.clock.clone(),
        }
    }

    /// The executions of the converge job and the roots job of `gcp`,
    /// recorded in `store`; `tokens` mints the GitHub access of the first
    /// (none in an execution).
    fn executor(
        &self,
        gcp: &GcpCloud,
        store: Arc<dyn Store>,
        tokens: Option<Arc<dyn sandcastle_core::providers::RepoTokens>>,
    ) -> CloudRun {
        let job = |name: &str| {
            let (project, region) = (&gcp.project, &gcp.region);
            format!("projects/{project}/locations/{region}/jobs/{name}")
        };
        CloudRun {
            base: self.apis.run.clone(),
            job: job(&gcp.converge_job),
            roots_job: job(&gcp.roots_job),
            reconcile_job: job(&gcp.reconcile_job),
            settings: self.settings_path.clone(),
            credentials: self.credentials.clone(),
            store,
            clock: self.clock.clone(),
            tokens,
        }
    }

    /// The images of `gcp`'s builds on Artifact Registry: the package
    /// `build` of the images repository (its last segment).
    #[must_use]
    pub fn images(&self, gcp: &GcpCloud) -> ArtifactImages {
        let repository = gcp.images_repository.rsplit('/').next().unwrap_or_default();
        ArtifactImages {
            base: self.apis.artifacts.clone(),
            package: format!(
                "projects/{}/locations/{}/repositories/{repository}/packages/{PACKAGE}",
                gcp.project, gcp.region
            ),
            images: gcp.images_repository.clone(),
            credentials: self.credentials.clone(),
            clock: self.clock.clone(),
        }
    }

    /// The asset bundles of `gcp`'s builds on Artifact Registry: each
    /// incarnation's package of the images repository.
    #[must_use]
    pub fn assets(&self, gcp: &GcpCloud) -> ArtifactAssets {
        ArtifactAssets {
            base: self.apis.artifacts.clone(),
            docker: self.apis.docker.clone(),
            tokens: Tokens::default(),
            images: gcp.images_repository.clone(),
            credentials: self.credentials.clone(),
            clock: self.clock.clone(),
        }
    }

    /// The adopter's secrets of `gcp` on Secret Manager that
    /// `bootstrap/gcp` granted, read with this process's identity.
    #[must_use]
    pub fn secrets(&self, gcp: &GcpCloud) -> SecretManager {
        SecretManager {
            base: self.apis.secrets.clone(),
            project: gcp.project.clone(),
            granted: gcp.env_secrets.clone(),
            build_granted: gcp.build_secrets.clone(),
            credentials: self.credentials.clone(),
        }
    }

    /// The shared states of `gcp` (`cloud.gcp.read_state`), read with this
    /// process's identity; `check`: each read first asks Google for its own
    /// write permissions on the bucket (the instance's identities, not a
    /// human's `sandcastle import`).
    #[must_use]
    pub fn states(&self, gcp: &GcpCloud, check: bool) -> GcsStates {
        GcsStates {
            base: self.apis.storage.clone(),
            listed: gcp.read_state.clone(),
            state_bucket: gcp.state_bucket.clone(),
            written: vec![gcp.store_bucket.clone(), gcp.source_bucket.clone()],
            credentials: self.credentials.clone(),
            check,
            clock: self.clock.clone(),
        }
    }

    /// The lock records on the state bucket of `gcp`.
    fn state(&self, gcp: &GcpCloud) -> GcsState {
        GcsState {
            objects: self.bucket(&gcp.state_bucket),
            clock: self.clock.clone(),
        }
    }
}

/// The settings of `path` on the `gcp` adapter, on Google's APIs; the
/// process's record is renewed in the background for as long as it runs.
///
/// # Errors
///
/// When the settings cannot be read or have no `cloud.gcp`, or the
/// instance cannot start (as [`start`]).
pub fn load(path: &Path) -> anyhow::Result<Started> {
    let named = || format!("the instance settings {}", path.display());
    let settings = read(path).with_context(named)?;
    let started = start(settings, &World::google(path)?).with_context(named)?;
    if let Some(process) = started.process.clone() {
        tokio::spawn(async move { process.keep().await });
    }
    Ok(started)
}

/// The instance settings of `path`.
///
/// # Errors
///
/// When the file cannot be read or holds no valid settings.
pub fn read(path: &Path) -> anyhow::Result<Settings> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(Settings::from_yaml(&text)?)
}

/// `settings` on the `gcp` adapter in `world`, as a new process whose
/// record is written.
///
/// Its Ops launch the passes due at once, the remover where a pass finds a
/// removal owed, and ask
/// GitHub as the App for the installations of a config's repositories
/// before `approve-config` approves it; the caller keeps the process alive
/// ([`Process::keep`]).
///
/// # Errors
///
/// When the settings have no `cloud.gcp`, its secrets lack the App's id or
/// key (the error names which), or the process's record cannot be written.
pub fn start(settings: Settings, world: &World) -> anyhow::Result<Started> {
    let gcp = settings.gcp()?.clone();
    let secrets = Path::new(&gcp.secrets).to_path_buf();
    let store = world.bucket(&gcp.store_bucket);
    let http = Arc::new(app_github(&settings, &secrets)?);
    let process = Arc::new(Process::begin(store.clone(), world.clock.clone())?);
    let executor = Arc::new(world.executor(&gcp, store.clone(), Some(http.clone())));
    let builder = world.builders(&settings)?;
    let ops = Ops::new(
        Providers {
            settings: Arc::new(settings),
            store,
            github: http.clone(),
            executor: executor.clone(),
            images: Arc::new(world.images(&gcp)),
            builder: builder.clone(),
            registry: Arc::new(world.assets(&gcp)),
            state: Arc::new(world.state(&gcp)),
            clock: world.clock.clone(),
        },
        process.id().to_owned(),
    );
    let settings = ops.settings.clone();
    Ok(Started {
        ops: (ops.with_hooks(http.clone()).with_remover(executor.clone()))
            .with_passes(executor)
            .with_installations(http.clone())
            .with_secrets(builder)
            .with_states(Arc::new(world.states(&gcp, true))),
        settings,
        http,
        secrets,
        process: Some(process),
    })
}
