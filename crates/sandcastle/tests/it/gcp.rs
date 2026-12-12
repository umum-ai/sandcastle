//! `serve` on `gcp` settings (`sandcastle::gcp::start`), its Store on the
//! Cloud Storage double and GitHub the stand's fake one, on a loopback port
//! each: `/v1/health` answers, an approver approves the seeded config and
//! it shows current, and an allowed account signs in over MCP. A staging's
//! life on gcp is `gcp_staging`'s.

use std::{os::unix::fs::PermissionsExt, path::Path, sync::Arc, time::Duration};

use axum::{body::Body, http::Request};
use sandcastle_core::{
    clock::{ManualClock, SystemClock},
    config::config_id,
};
use sandcastle_gcp::{credentials::Credentials, double::Google};
use sandcastle_local::{
    fake_github::{App, Installation, Repos, router_with_app},
    secrets::{GITHUB_APP_ID, GITHUB_APP_SECRET, GITHUB_WEBHOOK_SECRET, app_key},
};
use serde_json::{Value, json};

use crate::{
    common::router::{mcp, rpc_result, send},
    gcp_world::{self, exchange, rest, tofu::TofuDouble},
    stand::ROOT,
};

const CONFIG: &str = "version: 1
iac: {binary: tofu, version: 1.13.11}
allow: [demo-agent, demo-approver]
repos: [demo/infra, demo/hello]
stack: {repo: demo/infra, path: stack}
services:
  hello: {repo: demo/hello, build: {dockerfile: Dockerfile}}
limits: {ttl: 1h, stagings: 2}
";

const AGENT: &str = "gho_fake_demo_agent_0123456789abcdef";
const APPROVER: &str = "gho_fake_demo_approver_0123456789abc";

fn write_secret(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// The fake GitHub of the demo repositories and a control repository
/// holding [`CONFIG`], with the App of the secrets in `secrets`: its URL.
async fn github(dir: &Path, secrets: &Path, public_key: String) -> String {
    let control = dir.join("control/demo/control/main");
    std::fs::create_dir_all(&control).unwrap();
    std::fs::write(control.join("sandcastle.yaml"), CONFIG).unwrap();
    let repos = Repos::load(&Path::new(ROOT).join("demo/repos")).unwrap();
    let repos = repos
        .with(Repos::load(&dir.join("control")).unwrap())
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = App {
        client_id: "Iv23.test".into(),
        client_secret: std::fs::read_to_string(secrets.join(GITHUB_APP_SECRET)).unwrap(),
    };
    let installation = Installation {
        webhook_url: "http://127.0.0.1:1/github/webhook".into(),
        webhook_secret: "hook".into(),
        app_id: "4242".into(),
        public_key,
        token_lifetime: Duration::from_hours(1),
    };
    // the App's JWTs are signed on the system's clock (HttpGitHub's)
    let router = router_with_app(repos, Some(app), Some(installation), Arc::new(SystemClock));
    tokio::spawn(async move { axum::serve(listener, router).await });
    url
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn serve_on_gcp_settings_approves_a_config_and_signs_in() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = dir.path().join("secrets");
    std::fs::create_dir_all(&secrets).unwrap();
    write_secret(&secrets, GITHUB_APP_ID, "4242\n");
    write_secret(&secrets, GITHUB_APP_SECRET, "app secret");
    write_secret(&secrets, GITHUB_WEBHOOK_SECRET, "hook");
    let public_key = app_key(&secrets).unwrap();
    let github = github(dir.path(), &secrets, public_key).await;
    let google = Arc::new(Google::default());
    google.accept("ya29.serve");
    let storage = google.clone().serve().await;
    let settings = format!(
        "version: 1
builder:
  provider: gcp_cloud_build
  gcp_cloud_build: {{project: p, region: europe-west1, source_bucket: source, images_repository: europe-west1-docker.pkg.dev/p/images, builder_account: b@p.iam.gserviceaccount.com}}
cloud:
  adapter: gcp
  gcp: {{project: p, region: europe-west1, secrets: {secrets:?}, store_bucket: store,
        state_bucket: state, images_repository: images, source_bucket: source, instance: sc,
        converge_job: converge, roots_job: roots, reconcile_job: reconcile, roots_account: l@p.iam.gserviceaccount.com,
        service_account: s@p.iam.gserviceaccount.com, deployer_account: d@p.iam.gserviceaccount.com,
        builder_account: b@p.iam.gserviceaccount.com, runtime_account: r@p.iam.gserviceaccount.com}}
public_url: https://serve.test
github: {{url: {github:?}, client_id: Iv23.test, bot: 'sandcastle-stand[bot]'}}
control: {{repo: demo/control, path: sandcastle.yaml}}
"
    );
    let settings = sandcastle_core::config::Settings::from_yaml(&settings).unwrap();
    let clock = Arc::new(ManualClock::new(Duration::from_hours(500_000)));
    let credentials = Arc::new(Credentials::fixed("ya29.serve", clock.clone()));
    let parent = "projects/p/locations/europe-west1";
    let tofu = TofuDouble::new(google.clone(), parent, "sc", clock.clone());
    let world = gcp_world::world(&storage, credentials, clock, dir.path(), Arc::new(tofu));
    let started = sandcastle::gcp::start(settings, &world).unwrap();
    let (ops, router) = started.router(vec!["demo-approver".into()]).unwrap();

    let health = Request::get("/v1/health").body(Body::empty()).unwrap();
    assert_eq!(send(router.clone(), health).await.0, 200);

    // the config seeded in the control repository, pending after a pass, approved
    let approver = exchange(&router, APPROVER).await;
    sandcastle_server::reconcile(&ops).await;
    let id = config_id(CONFIG.as_bytes());
    let (status, configs) = rest(&router, "GET", "/v1/config", &approver, Value::Null).await;
    assert_eq!(
        (status, &configs["pending"]["id"]),
        (200, &json!(id)),
        "{configs}"
    );
    let path = format!("/v1/config/{id}");
    let (status, body) = rest(&router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    let (_, configs) = rest(&router, "GET", "/v1/config", &approver, Value::Null).await;
    assert_eq!(configs["current"]["id"], json!(id), "{configs}");
    assert_eq!(configs["pending"], Value::Null);
    assert!(google.names("store").contains(&"config/current".to_owned()));

    // an allowed account signs in over MCP; without a token, the challenge
    let agent = exchange(&router, AGENT).await;
    let list = |token| mcp(token, "tools/list", json!({}));
    assert_eq!(send(router.clone(), list(None)).await.0, 401);
    let (status, body) = send(router.clone(), list(Some(&agent))).await;
    assert_eq!(status, 200, "{body}");
    assert!(
        rpc_result(&body)["result"]["tools"].as_array().is_some(),
        "{body}"
    );
}
