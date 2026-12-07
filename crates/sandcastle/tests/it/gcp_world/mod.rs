//! An instance on `gcp` settings in the test's process: the Google double
//! (Cloud Storage, Cloud Run, Cloud Build) and the fake GitHub with the App
//! installed, each on a loopback port; the tofu double; a clock the test
//! moves. Each [`Stand::start`] is a process of its own (`serve` or
//! `reconcile`) over the same Store; an execution of the converge job is
//! what [`Runs`] says ([`executions`]).

pub mod executions;
pub mod tofu;
pub mod walk;

use std::{
    collections::BTreeMap,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use axum::{
    Router,
    body::Body,
    extract::Request,
    http::{Method, StatusCode},
    middleware::{Next, from_fn},
    response::IntoResponse,
};
use http_body_util::BodyExt;
use sandcastle::{gcp::World, serve::Started};
use sandcastle_core::{
    clock::{ManualClock, SystemClock},
    config::{Settings, config_id},
    control::{Current, make_current},
    faults::Faults,
    ops::Ops,
    process::Launcher,
    providers::{Fetch, ProbeResponse, Prober},
};
use sandcastle_gcp::{
    Endpoints, credentials::Credentials, double::Google, process::Process, storage::GcsStore,
};
use sandcastle_local::{
    fake_github::{App, Repos, router_with_app},
    secrets::{GITHUB_APP_ID, GITHUB_APP_KEY, GITHUB_APP_SECRET, GITHUB_WEBHOOK_SECRET},
};
use sandcastle_server::auth::{ACCESS_TOKEN, TOKEN_EXCHANGE};
use serde_json::Value;
use tokio::sync::mpsc;
use tower::ServiceExt;

use crate::{
    common::{APP_KEY, installation, router::send},
    stand::ROOT,
};
pub use executions::{Ended, Removed, Runs};
use tofu::TofuDouble;

pub const PROJECT: &str = "p";
pub const REGION: &str = "europe-west1";
pub const INSTANCE: &str = "sc";
pub const STATE: &str = "state";
pub const SOURCE: &str = "source";
pub const IMAGES: &str = "europe-west1-docker.pkg.dev/p/sc-images";
pub const JOB: &str = "projects/p/locations/europe-west1/jobs/converge";
/// The access token every client of the instance presents.
pub const TOKEN: &str = "ya29.stand";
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
    /// The instance settings of `serve` and `reconcile`.
    pub settings: Settings,
    /// The points the executions stop at (armed by the test).
    pub faults: Faults,
    runs: Mutex<Runs>,
    /// Each execution's run, by its name: what a cancel stops.
    tasks: Arc<Mutex<BTreeMap<String, tokio::task::AbortHandle>>>,
    ended: tokio::sync::Mutex<mpsc::UnboundedReceiver<Ended>>,
    tell: mpsc::UnboundedSender<Ended>,
    removed: tokio::sync::Mutex<mpsc::UnboundedReceiver<Removed>>,
    removed_tell: mpsc::UnboundedSender<Removed>,
}

/// `serve` of one process: its Ops, router and process record.
pub struct Serve {
    pub ops: Arc<Ops>,
    pub router: Router,
    pub process: Arc<Process>,
}

fn write_secret(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// Every probe answers 200.
struct Up;

#[async_trait]
impl Prober for Up {
    async fn get(&self, _url: &str) -> anyhow::Result<ProbeResponse> {
        Ok(ProbeResponse {
            status: 200,
            body: "ok".into(),
        })
    }
}

/// No release is fetched: the image ships `tofu`.
struct NoReleases;

#[async_trait]
impl Fetch for NoReleases {
    async fn get(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        anyhow::bail!("the stand downloads nothing: {url}")
    }
}

/// A world on the double at `base`, its `tofu` the file `dir/tofu`
/// ([`ship`]).
pub fn world(
    base: &str,
    credentials: Arc<Credentials>,
    clock: Arc<ManualClock>,
    dir: &Path,
    launcher: Arc<dyn Launcher>,
) -> World {
    let tofu = dir.join("tofu");
    World {
        apis: Endpoints::all(base),
        credentials,
        clock,
        launcher,
        prober: Arc::new(Up),
        fetch: Arc::new(NoReleases),
        tofu: Some(tofu),
        work: dir.join("work"),
        settings_path: "/secrets/settings/settings.yaml".into(),
        faults: Faults::default(),
    }
}

/// Writes the shipped `tofu` of the worlds in `dir`.
pub fn ship(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("tofu"), b"the shipped tofu\n").unwrap();
}

/// The fake GitHub of the demo repositories and the control repository
/// holding [`CONFIG`], the App installed: its router, served, and its URL.
async fn github(
    dir: &Path,
    mint_down: Arc<AtomicBool>,
    forbidden: Arc<AtomicBool>,
) -> (Router, String) {
    let control = dir.join("control/demo/control/main");
    std::fs::create_dir_all(&control).unwrap();
    std::fs::write(control.join("sandcastle.yaml"), CONFIG).unwrap();
    let two = dir.join("control/demo/control").join(TWO_INSTALLATIONS);
    std::fs::create_dir_all(&two).unwrap();
    std::fs::write(two.join("sandcastle.yaml"), two_installations()).unwrap();
    let repos = Repos::load(&Path::new(ROOT).join("demo/repos")).unwrap();
    let repos = repos
        .with(Repos::load(&dir.join("control")).unwrap())
        .unwrap();
    let app = App {
        client_id: "Iv23.test".into(),
        client_secret: "app secret".into(),
    };
    let installation = installation("http://127.0.0.1:1/github/webhook".into());
    // the App's JWTs are signed on the system's clock (HttpGitHub's)
    let fake = router_with_app(repos, Some(app), Some(installation), Arc::new(SystemClock));
    let fake = fake.layer(from_fn(move |request: Request, next: Next| {
        let down = mint_down.load(Ordering::SeqCst)
            && request.method() == Method::POST
            && request.uri().path().starts_with("/app/installations/")
            && request.uri().path().ends_with("/access_tokens");
        let forbid = forbidden.load(Ordering::SeqCst)
            && request.uri().path().contains("/tarball/")
            && request.headers().contains_key("authorization");
        async move {
            if down {
                return (StatusCode::SERVICE_UNAVAILABLE, "unavailable").into_response();
            }
            if forbid {
                let message = r#"{"message": "Resource not accessible by integration"}"#;
                return (StatusCode::FORBIDDEN, message).into_response();
            }
            next.run(request).await
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let served = fake.clone();
    tokio::spawn(async move { axum::serve(listener, served).await });
    (fake, url)
}

/// The instance settings on the double, GitHub at `github`, the secret
/// area `secrets`.
pub fn settings(secrets: &Path, github: &str) -> Settings {
    let secrets = secrets.display();
    let text = format!(
        "version: 1
cloud:
  adapter: gcp
  gcp: {{project: {PROJECT}, region: {REGION}, secrets: '{secrets}', store_bucket: store,
        state_bucket: {STATE}, images_repository: {IMAGES}, source_bucket: {SOURCE},
        instance: {INSTANCE}, converge_job: converge,
        service_account: s@p.iam.gserviceaccount.com, deployer_account: d@p.iam.gserviceaccount.com,
        builder_account: b@p.iam.gserviceaccount.com, runtime_account: r@p.iam.gserviceaccount.com}}
public_url: https://serve.test
github: {{url: {github:?}, client_id: Iv23.test, bot: 'sandcastle-stand[bot]'}}
control: {{repo: demo/control, path: sandcastle.yaml}}
"
    );
    Settings::from_yaml(&text).unwrap()
}

impl Stand {
    /// The stand, `config` approved; executions run `converge`.
    pub async fn new(config: &str) -> Arc<Self> {
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets");
        std::fs::create_dir_all(&secrets).unwrap();
        write_secret(&secrets, GITHUB_APP_ID, "4242\n");
        write_secret(&secrets, GITHUB_APP_KEY, &APP_KEY.0);
        write_secret(&secrets, GITHUB_APP_SECRET, "app secret");
        write_secret(&secrets, GITHUB_WEBHOOK_SECRET, "hook");
        let (mint_down, fetch_forbidden) = (Arc::default(), Arc::default());
        let (fake, url) = github(
            dir.path(),
            Arc::clone(&mint_down),
            Arc::clone(&fetch_forbidden),
        )
        .await;
        let google = Arc::new(Google::default());
        google.accept(TOKEN);
        google.run.job(JOB);
        let base = google.clone().serve().await;
        let parent = format!("projects/{PROJECT}/locations/{REGION}");
        let tofu = Arc::new(TofuDouble::new(google.clone(), &parent, INSTANCE));
        let (tell, ended) = mpsc::unbounded_channel();
        let (removed_tell, removed) = mpsc::unbounded_channel();
        let stand = Arc::new(Self {
            settings: settings(&secrets, &url),
            dir,
            google,
            base,
            fake,
            mint_down,
            fetch_forbidden,
            clock: Arc::new(ManualClock::new(Duration::from_hours(500_000))),
            tofu,
            faults: Faults::new(),
            runs: Mutex::new(Runs::Converge),
            tasks: Arc::default(),
            ended: tokio::sync::Mutex::new(ended),
            tell,
            removed: tokio::sync::Mutex::new(removed),
            removed_tell,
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
            ..world(
                &self.base,
                self.credentials(),
                self.clock.clone(),
                &dir,
                self.tofu.clone(),
            )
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

/// `method path` of `router` over REST with `token`: the status and JSON.
pub async fn rest(
    router: &Router,
    method: &str,
    path: &str,
    token: &str,
    body: Value,
) -> (u16, Value) {
    let request = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let (status, body) = send(router.clone(), request).await;
    (
        status,
        serde_json::from_str(&body).unwrap_or(Value::String(body)),
    )
}

/// A Sandcastle token for the GitHub token `github`, by token exchange.
pub async fn exchange(router: &Router, github: &str) -> String {
    let form = format!(
        "grant_type={TOKEN_EXCHANGE}&subject_token={github}&subject_token_type={ACCESS_TOKEN}"
    );
    let request = axum::http::Request::post("/oauth/token")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(form))
        .unwrap();
    let (status, body) = send(router.clone(), request).await;
    assert_eq!(status, 200, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    body["access_token"].as_str().unwrap().into()
}
