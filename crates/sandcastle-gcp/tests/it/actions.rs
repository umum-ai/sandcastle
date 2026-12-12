//! The run name binds a workflow to the original claim even without a
//! dispatch response. Only a successful run can supply a reusable digest.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Json, Router,
    http::StatusCode,
    routing::{get, post},
};
use sandcastle_core::{
    builds::Unread,
    config::{Actions, ImageBuilder},
    providers::{Attempt, BuildLog, Builder},
};
use serde_json::{Value, json};

use super::build::{Stand, stand_with};

const ATTEMPT: &str = "gha-1234567890abcdef1234567890abcdef";
const LOG: &str = "https://github.com/acme/images/actions/runs/53";
const TOKEN: &str = "sc-build-token";

async fn configured(app: Router) -> Stand {
    let mut s = stand_with(Some(TOKEN)).await;
    s.google.secrets.add("p", "dispatch", "only-for-actions");
    s.google.secrets.create("p", TOKEN);
    s.google.secrets.clock(s.clock.clone());
    s.google.iam.clock(s.clock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let builder = Arc::get_mut(&mut s.builder).unwrap();
    builder.github = format!("http://{}", listener.local_addr().unwrap());
    builder.image_builder = ImageBuilder::GithubActions(Actions {
        repo: "acme/images".into(),
        branch: "main".into(),
        token_secret: "dispatch".into(),
    });
    tokio::spawn(async move { axum::serve(listener, app).await });
    s
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn github_actions_lost_dispatch_recovers_only_a_successful_run() {
    for conclusion in ["success", "failure"] {
        let submits = Arc::new(AtomicUsize::new(0));
        let count = submits.clone();
        let polls = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route("/repos/acme/images/actions/workflows/sandcastle.yml/dispatches",post(move || async move {
                count.fetch_add(1,Ordering::SeqCst);
                StatusCode::BAD_GATEWAY
            }))
            .route("/repos/acme/images/actions/workflows/sandcastle.yml/runs",get(move || async move {
                let running = polls.fetch_add(1,Ordering::SeqCst)==0;
                let status = if running {"in_progress"} else {"completed"};
                Json(json!({"total_count":2,"workflow_runs":[
                    {"id":54,"display_title":"another attempt","html_url":"other","status":"queued"},
                    {"id":53,"display_title":format!("sandcastle-{ATTEMPT}"),"html_url":LOG,
                     "status":status,"conclusion":(!running).then_some(conclusion)}
                ]}))
            }));
        let s = configured(app).await;
        let mut request = s.request(ATTEMPT);
        request
            .secrets
            .insert("pkg".into(), "builder-access-token".into());
        let error = s.builder.build(&request).await.unwrap_err();
        assert!(error.is::<Unread>(), "{error:#}");
        assert_eq!(s.builder.find(ATTEMPT).await.unwrap(), Attempt::Running);
        assert_eq!(s.google.names("source").len(), 2);
        assert_eq!(s.google.secrets.versions("p", TOKEN)[0].0, "ENABLED");
        let digest = format!("sha256:{}", "b".repeat(64));
        s.google.artifacts.push(&s.builder.tag(ATTEMPT), &digest);
        let recovered = s.builder.find(ATTEMPT).await.unwrap();
        if conclusion == "success" {
            assert_eq!(
                recovered,
                Attempt::Finished {
                    digest,
                    log: Some(BuildLog::Link(LOG.into()))
                }
            );
        } else {
            assert_eq!(recovered, Attempt::Absent);
            assert_eq!(s.google.artifacts.versions(), Vec::<String>::new());
        }
        assert_eq!(s.google.names("source"), Vec::<String>::new());
        assert_eq!(s.google.secrets.versions("p", TOKEN)[0].0, "DESTROYED");
        assert_eq!(submits.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn github_actions_rejection_cleans_inputs_without_a_fallback_build() {
    let app = Router::new().route(
        "/repos/acme/images/actions/workflows/sandcastle.yml/dispatches",
        post(|| async { StatusCode::FORBIDDEN }),
    );
    let s = configured(app).await;
    let error = s.builder.build(&s.request(ATTEMPT)).await.unwrap_err();
    assert!(!error.is::<Unread>());
    assert!(error.to_string().contains("403"));
    assert_eq!(s.google.names("source"), Vec::<String>::new());
    assert_eq!(s.google.build.builds(), Vec::<Value>::new());
}
