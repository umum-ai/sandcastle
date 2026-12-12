//! An instance on `gcp` settings in the test's process: the Google double
//! (Cloud Storage, Cloud Run, Cloud Build) and the fake GitHub with the App
//! installed, each on a loopback port; the tofu double; a clock the test
//! moves. Each [`Stand::start`] is a process of its own (`serve` or
//! `reconcile`) over the same Store; an execution of the converge job is
//! what [`Runs`] says ([`executions`]).

pub mod assets;
pub mod executions;
mod github;
pub mod read_state;
pub mod roots;
pub mod roots_backend;
pub mod roots_faults;
mod roots_flow;
pub mod roots_kinds;
pub mod roots_locks;
pub mod roots_tofu;
pub mod secrets;
pub mod tofu;
pub mod walk;
pub mod world;

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::Duration,
};

use axum::{Router, body::Body, http::StatusCode};
use http_body_util::BodyExt;
use sandcastle::{gcp::World, serve::Started};
use sandcastle_core::{
    clock::ManualClock,
    config::{Settings, config_id},
    control::{Current, make_current},
    faults::Faults,
    ops::Ops,
};
use sandcastle_gcp::{
    credentials::Credentials,
    double::{Google, run::Ran},
    process::Process,
    storage::GcsStore,
};
use sandcastle_local::secrets::{
    GITHUB_APP_ID, GITHUB_APP_KEY, GITHUB_APP_SECRET, GITHUB_WEBHOOK_SECRET,
};
use serde_json::Value;
use tokio::sync::mpsc;
use tower::ServiceExt;

use crate::common::{APP_KEY, FakeReleases};
pub use executions::{Ended, Migrations, Removed, Runs};
use github::github;
pub use github::{exchange, rest};
use roots_tofu::RootsTofu;
use tofu::TofuDouble;
use world::write_secret;
pub use world::{settings, ship, world};

pub const PROJECT: &str = "p";
pub const REGION: &str = "europe-west1";
pub const INSTANCE: &str = "sc";
pub const STATE: &str = "state";
pub const SOURCE: &str = "source";
pub const IMAGES: &str = "europe-west1-docker.pkg.dev/p/sc-images";
pub const JOB: &str = "projects/p/locations/europe-west1/jobs/converge";
pub const RECONCILE_JOB: &str = "projects/p/locations/europe-west1/jobs/reconcile";
/// The shared state the instance settings list (`cloud.gcp.read_state`):
/// the object `stand/default.tfstate` of the bucket `shared`.
pub const SHARED_STATE: &str = "gs://shared/stand";
/// The access token every client of the instance presents.
pub const TOKEN: &str = "ya29.stand";
/// The access token of the converge job's executions, the deployer's.
pub const DEPLOYER_TOKEN: &str = "ya29.deployer";
pub const AGENT: &str = "gho_fake_demo_agent_0123456789abcdef";
pub const APPROVER: &str = "gho_fake_demo_approver_0123456789abc";

/// The config of the control repository: Google Cloud's example stack and
/// `hello`.
pub const CONFIG: &str = "version: 1
iac: {binary: tofu, version: 1.13.11}
allow: [demo-agent, demo-approver]
repos: [demo/infra-gcp, demo/hello]
stack: {repo: demo/infra-gcp, path: stack}
services:
  hello: {repo: demo/hello, build: {dockerfile: Dockerfile}}
limits: {ttl: 1h, stagings: 2}
";

/// [`CONFIG`] with the asset service `site` too: the stand's two-service
/// example, as `gcp_control` (`scripts/stack-lib/gcp.sh`) writes it.
pub fn two_services() -> String {
    let site = "  site: {repo: demo/site, build: {dockerfile: Dockerfile, target: assets, output: assets, args: {STAGING: \"{name}\"}}}\n";
    CONFIG
        .replace("demo/hello]", "demo/hello, demo/site]")
        .replace("limits:", &format!("{site}limits:"))
}

/// The branch of the control repository whose config ([`two_installations`])
/// a walk makes the default to pend it.
pub const TWO_INSTALLATIONS: &str = "two-installations";

/// [`CONFIG`] reading `demo-second/hello` too, the repository of the App's
/// second installation: valid, but spanning two installations.
pub fn two_installations() -> String {
    CONFIG.replace(
        "repos: [demo/infra-gcp, demo/hello]",
        "repos: [demo/infra-gcp, demo/hello, demo-second/hello]",
    )
}

pub struct Stand {
    pub dir: tempfile::TempDir,
    pub google: Arc<Google>,
    pub base: String,
    /// The fake GitHub's router, for the test's reads (`/_stand/tokens`).
    pub fake: Router,
    /// While set, the fake answers 503 to every installation token request.
    pub mint_down: Arc<AtomicBool>,
    /// While set, the fake answers 403 to every tarball read with a token,
    /// as GitHub answers a token it forbids (a suspended installation's).
    pub fetch_forbidden: Arc<AtomicBool>,
    pub clock: Arc<ManualClock>,
    pub tofu: Arc<TofuDouble>,
    /// The release source the executions download `IaC` binaries from.
    pub releases: Arc<FakeReleases>,
    /// The `tofu` of the roots job's executions.
    pub roots_tofu: Arc<RootsTofu>,
    /// The instance settings of `serve` and `reconcile`.
    pub settings: Settings,
    /// The points the executions stop at (armed by the test).
    pub faults: Faults,
    runs: Mutex<Runs>,
    /// What the executions of a migration job do.
    pub migrations: Mutex<Migrations>,
    /// Each execution's run, by its name: what a cancel stops.
    tasks: Arc<Mutex<BTreeMap<String, tokio::task::JoinHandle<()>>>>,
    ended: tokio::sync::Mutex<mpsc::UnboundedReceiver<Ended>>,
    tell: mpsc::UnboundedSender<Ended>,
    removed: tokio::sync::Mutex<mpsc::UnboundedReceiver<Removed>>,
    removed_tell: mpsc::UnboundedSender<Removed>,
    /// Each execution of the roots job that ran, and what it returned.
    rooted: tokio::sync::Mutex<mpsc::UnboundedReceiver<(Ran, roots::Returned)>>,
    rooted_tell: mpsc::UnboundedSender<(Ran, roots::Returned)>,
    /// Told of each end of an execution the stand ran.
    ended_one: tokio::sync::Notify,
    migrated: tokio::sync::Mutex<mpsc::UnboundedReceiver<Ran>>,
    migrated_tell: mpsc::UnboundedSender<Ran>,
}

/// `serve` of one process: its Ops, router and process record.
pub struct Serve {
    pub ops: Arc<Ops>,
    pub router: Router,
    pub process: Arc<Process>,
    tasks: Arc<Mutex<BTreeMap<String, tokio::task::JoinHandle<()>>>>,
}

/// The test's end: every execution still running (a remover the last pass
/// launched) is stopped while the doubles still answer. The runtime's end
/// would otherwise wait forever for its Store call, blocking in place on a
/// double that no longer runs.
impl Drop for Serve {
    fn drop(&mut self) {
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
                for task in tasks.into_values() {
                    task.abort();
                    let _ = task.await;
                }
            });
        });
    }
}

impl Stand {
    /// The stand, `config` approved; executions run `converge`.
    pub async fn new(config: &str) -> Arc<Self> {
        Self::with_workflow(config, Router::new(), |_| {}).await
    }

    pub async fn with_workflow(
        config: &str,
        routes: Router,
        setup: impl FnOnce(&mut Settings),
    ) -> Arc<Self> {
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets");
        std::fs::create_dir_all(&secrets).unwrap();
        write_secret(&secrets, GITHUB_APP_ID, "4242\n");
        write_secret(&secrets, GITHUB_APP_KEY, &APP_KEY.0);
        write_secret(&secrets, GITHUB_APP_SECRET, "app secret");
        write_secret(&secrets, GITHUB_WEBHOOK_SECRET, "hook");
        let (mint_down, fetch_forbidden) = (Arc::default(), Arc::default());
        let (fake, url) = github(
            routes,
            dir.path(),
            Arc::clone(&mint_down),
            Arc::clone(&fetch_forbidden),
        )
        .await;
        let google = Arc::new(Google::default());
        google.accept(TOKEN);
        google.accept_as(DEPLOYER_TOKEN, tofu::DEPLOYER);
        google.secrets.create(PROJECT, secrets::TOKEN_SECRET);
        google.accept_as(roots::ROOTS_TOKEN, roots::ROOTS_ACCOUNT);
        google.run.job(JOB);
        google.run.timeout(JOB, 3600);
        google.run.job(roots::ROOTS_JOB);
        google.run.invoked_job(RECONCILE_JOB);
        google
            .logging
            .view(&sandcastle_gcp::jobs::view(PROJECT, INSTANCE));
        google.store("store");
        let base = google.clone().serve().await;
        let parent = format!("projects/{PROJECT}/locations/{REGION}");
        let clock = Arc::new(ManualClock::new(Duration::from_hours(500_000)));
        google.logging.clock(clock.clone());
        google.run.clock(clock.clone());
        google.secrets.clock(clock.clone());
        google.iam.clock(clock.clone());
        let tofu = TofuDouble::new(google.clone(), &parent, INSTANCE, clock.clone());
        let tofu = Arc::new(tofu);
        let (tell, ended) = mpsc::unbounded_channel();
        let (removed_tell, removed) = mpsc::unbounded_channel();
        let (rooted_tell, rooted) = mpsc::unbounded_channel();
        let (migrated_tell, migrated) = mpsc::unbounded_channel();
        let mut settings = settings(&secrets, &url);
        setup(&mut settings);
        let stand = Arc::new(Self {
            settings,
            roots_tofu: Arc::new(RootsTofu::new(google.clone())),
            dir,
            google,
            base,
            fake,
            mint_down,
            fetch_forbidden,
            clock,
            tofu,
            releases: Arc::default(),
            faults: Faults::new(),
            runs: Mutex::new(Runs::Converge),
            migrations: Mutex::new(Migrations::Succeed),
            tasks: Arc::default(),
            ended: tokio::sync::Mutex::new(ended),
            tell,
            removed: tokio::sync::Mutex::new(removed),
            removed_tell,
            rooted: tokio::sync::Mutex::new(rooted),
            rooted_tell,
            ended_one: tokio::sync::Notify::new(),
            migrated: tokio::sync::Mutex::new(migrated),
            migrated_tell,
        });
        ship(&stand.dir.path().join("world"));
        stand.approve_config(config);
        let weak = Arc::downgrade(&stand);
        stand
            .google
            .run
            .on_run(move |ran| executions::execution(&weak, ran));
        stand
    }

    /// Makes `config` the approved one, as an approver's approval does.
    pub fn approve_config(&self, config: &str) {
        let current = Current {
            id: config_id(config.as_bytes()),
            commit: "0".repeat(40),
            content: config.into(),
        };
        make_current(&*self.bucket("store"), &current).unwrap();
    }

    /// The Store of `bucket`, on the double.
    pub fn bucket(&self, bucket: &str) -> Arc<GcsStore> {
        Arc::new(GcsStore::new(&self.base, bucket, self.credentials()))
    }

    pub fn credentials(&self) -> Arc<Credentials> {
        Arc::new(Credentials::fixed(TOKEN, self.clock.clone()))
    }

    /// Executions from now on do what `runs` says.
    pub fn runs(&self, runs: Runs) {
        *self.runs.lock().unwrap() = runs;
    }

    /// The world of the executions, stopping at the points
    /// [`Stand::faults`] arms.
    pub fn world(&self) -> World {
        let dir = self.dir.path().join("world");
        World {
            faults: self.faults.clone(),
            fetch: self.releases.clone(),
            ..world(
                &self.base,
                self.credentials(),
                self.clock.clone(),
                &dir,
                self.tofu.clone(),
            )
        }
    }

    /// The world of the converge job's executions: [`Stand::world`] with
    /// the deployer's token.
    pub fn execution_world(&self) -> World {
        World {
            credentials: Arc::new(Credentials::fixed(DEPLOYER_TOKEN, self.clock.clone())),
            ..self.world()
        }
    }

    /// A new process on the stand's settings.
    pub fn start(&self) -> Started {
        sandcastle::gcp::start(self.settings.clone(), &self.world()).unwrap()
    }

    /// `serve` as a new process, `demo-approver` its approver, its Ops
    /// stopping at the points `faults` arms.
    pub fn serve(&self, faults: Faults) -> Serve {
        let started = self.start();
        let process = started.process.clone().unwrap();
        let started = Started {
            ops: started.ops.with_faults(faults),
            ..started
        };
        let (ops, router) = started.router(vec!["demo-approver".into()]).unwrap();
        Serve {
            ops,
            router,
            process,
            tasks: self.tasks.clone(),
        }
    }

    /// The settings an execution runs on: the same, but its secret area is
    /// empty, as the converge job mounts none.
    pub fn execution_settings(&self) -> Settings {
        let mut settings = self.settings.clone();
        let empty: PathBuf = self.dir.path().join("no-secrets");
        std::fs::create_dir_all(&empty).unwrap();
        settings.cloud.gcp.as_mut().unwrap().secrets = empty.display().to_string();
        settings
    }

    /// The next execution that ran `converge` to its end.
    pub async fn finished(&self) -> Ended {
        self.ended.lock().await.recv().await.unwrap()
    }

    /// The next execution that ran `remove` to its end.
    pub async fn removed(&self) -> Removed {
        self.removed.lock().await.recv().await.unwrap()
    }

    /// The fake GitHub's `/_stand/tokens`, as JSON.
    ///
    /// An execution's token there is the one limited to repositories whose
    /// permissions are `contents: read` alone ([`execution`]).
    pub async fn tokens(&self) -> Value {
        let request = axum::http::Request::get("/_stand/tokens")
            .header("accept", "application/json")
            .body(Body::empty())
            .unwrap();
        let answer = self.fake.clone().oneshot(request).await.unwrap();
        let body = answer.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&body).unwrap()
    }

    /// `POST path` of the fake GitHub's `/_stand` routes with the form
    /// `form`, as JSON.
    pub async fn on_fake(&self, path: &str, form: &str) -> Value {
        let request = axum::http::Request::post(path)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(form.to_owned()))
            .unwrap();
        let answer = self.fake.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::OK, "{path}");
        let body = answer.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&body).unwrap()
    }

    /// The journal of `name`, as the Store holds it.
    pub fn journal(&self, name: &str) -> Value {
        let (_, bytes) = self
            .google
            .object("store", &format!("journal/{name}"))
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
}

/// Whether `token`, as `/_stand/tokens` shows it, is an execution's: limited
/// to repositories, its permissions `contents: read` alone. Every token
/// Sandcastle mints has a scope; the others ask for other permissions.
pub fn execution(token: &Value) -> bool {
    token["scope"]["repositories"].is_array()
        && token["scope"]["permissions"] == serde_json::json!({"contents": "read"})
}
