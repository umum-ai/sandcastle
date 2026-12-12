//! Loopback GitHub Actions and GHCR package version API.
use crate::gcp_world::world::write_secret;
use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use sandcastle_core::config::builder::Builders;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

const PIN: &str = "0123456789abcdef0123456789abcdef01234567";
const PACKAGE: &str = "ghcr.io/operator/sandcastle";
pub fn reference() -> String {
    format!("{PACKAGE}@sha256:{}", "a".repeat(64))
}

pub fn actions(dir: &Path) -> Builders {
    for key in ["dispatch", "packages"] {
        std::fs::create_dir_all(dir.join(key)).unwrap();
    }
    write_secret(&dir.join("dispatch"), "dispatch", "dispatch-only");
    write_secret(&dir.join("packages"), "packages", "package-only");
    serde_yaml::from_str(&format!(
        "github_actions:
  repository: operator/images
  tag: trusted-v1
  commit: '{PIN}'
  credentials: '{}'
  package: sandcastle",
        dir.display()
    ))
    .unwrap()
}

#[derive(Default)]
pub struct Workflow(Mutex<Build>);
#[derive(Default)]
struct Build {
    inputs: Vec<Value>,
    tag: String,
    deleted: bool,
    fail: bool,
    response: Reply,
    extra_tags: Vec<String>,
    hidden: bool,
}

#[derive(Default)]
enum Reply {
    #[default]
    Acknowledge,
    Lost,
    Retry,
}

impl Workflow {
    pub fn hidden(&self, hidden: bool) {
        self.0.lock().unwrap().hidden = hidden;
    }
    pub fn tags(&self, tags: Vec<String>) {
        self.0.lock().unwrap().extra_tags = tags;
    }
    pub fn inputs(&self) -> Vec<Value> {
        self.0.lock().unwrap().inputs.clone()
    }
    pub fn deleted(&self) -> bool {
        self.0.lock().unwrap().deleted
    }
    pub fn fail(&self) {
        self.0.lock().unwrap().fail = true;
    }
    pub fn lose_response(&self) {
        self.0.lock().unwrap().response = Reply::Lost;
    }
    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/repos/operator/images", axum::routing::get(api))
            .route("/repos/operator/images/{*path}", axum::routing::any(api))
            .route("/orgs/operator/packages/{*path}", axum::routing::any(api))
            .with_state(self.clone())
    }
    pub async fn serve(self: &Arc<Self>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = self.router().route(
            "/repos/demo/hello",
            axum::routing::get(|headers: axum::http::HeaderMap| async move {
                assert!(!headers.contains_key("authorization"));
                Json(json!({"private":false}))
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await });
        url
    }
}

async fn api(State(state): State<Arc<Workflow>>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    let token = if path.starts_with("/orgs/") {
        "Bearer package-only"
    } else {
        "Bearer dispatch-only"
    };
    assert_eq!(request.headers()["authorization"], token);
    let body = axum::body::to_bytes(request.into_body(), 100_000)
        .await
        .unwrap();
    let mut build = state.0.lock().unwrap();
    let run = json!({"id":42,"head_sha":PIN,"event":"workflow_dispatch","run_attempt":1,
        "display_title":format!("sandcastle-{}",build.tag),"status":"completed",
        "conclusion":if build.fail {"failure"} else {"success"}});
    let value = match path.as_str() {
        "/repos/operator/images" => json!({"private":false}),
        "/repos/operator/images/commits/trusted-v1" => json!({"sha":PIN}),
        "/repos/operator/images/actions/workflows/sandcastle-image.yml/dispatches" => {
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["ref"], "trusted-v1");
            let inputs = &body["inputs"];
            assert!(!inputs.to_string().contains("-only"));
            build.tag = inputs["attempt"].as_str().unwrap().into();
            let spec: Value = serde_json::from_str(inputs["spec"].as_str().unwrap()).unwrap();
            assert_eq!(spec["repo"], "demo/hello");
            assert_eq!(spec["image"], PACKAGE);
            assert_eq!(spec["tree"].as_str().unwrap().len(), 64);
            build.inputs.push(spec);
            if matches!(build.response, Reply::Lost) {
                build.response = Reply::Retry;
                return StatusCode::BAD_GATEWAY.into_response();
            }
            json!({"workflow_run_id":42})
        }
        "/repos/operator/images/actions/workflows/sandcastle-image.yml/runs" => {
            if build.hidden {
                return Json(json!({"workflow_runs":[]})).into_response();
            }
            if matches!(std::mem::take(&mut build.response), Reply::Retry) {
                return StatusCode::TOO_MANY_REQUESTS.into_response();
            }
            json!({"workflow_runs":[run]})
        }
        "/repos/operator/images/actions/runs/42" => run,
        "/orgs/operator/packages/container/sandcastle" => json!({"visibility":"public"}),
        "/orgs/operator/packages/container/sandcastle/versions" => {
            if build.deleted {
                json!([])
            } else {
                let mut tags = build.extra_tags.clone();
                tags.push(build.tag.clone());
                json!([{"id":17,"name":format!("sha256:{}","a".repeat(64)),"metadata":{"container":{"tags":tags}}}])
            }
        }
        "/orgs/operator/packages/container/sandcastle/versions/17" => {
            build.deleted = true;
            return StatusCode::NO_CONTENT.into_response();
        }
        _ => panic!("{path}"),
    };
    Json(value).into_response()
}
