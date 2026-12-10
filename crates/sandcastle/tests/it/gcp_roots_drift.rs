//! The drift plans on Google Cloud: the one of a UTC day's first pass, those
//! asked for over REST and with the CLI, their outputs behind Sandcastle's
//! tokens, and a token of its own for each repository.

use std::{collections::BTreeMap, time::Duration};

use axum::http::StatusCode;
use sandcastle_gcp::executor::TOKENS_VAR;
use serde_json::{Value, json};

use crate::gcp_world::{
    AGENT, exchange, rest,
    roots::{NETWORK, PLATFORM, Roots, STATES, config},
};

/// The state of `root` in the drift issue.
async fn found(roots: &Roots, root: &str) -> String {
    let issue = roots.issue().await;
    let body = issue["body"].as_str().unwrap();
    let mut lines = body.lines();
    let line = lines.find(|l| l.starts_with(&format!("- `{root}`: ")));
    line.expect(body).to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_drift_is_planned_once_a_day_by_the_first_pass() {
    // the day's first pass was the quiet world's
    let roots = Roots::flowing().await;
    for day in 1..=2 {
        for _ in 0..2 {
            roots.two_ticks(None).await;
            roots.settled().await;
        }
        assert_eq!(roots.executions("drift-run").len(), day);
        roots.stand.clock.advance(Duration::from_hours(24));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_drift_asked_for_lists_a_changed_root_and_its_output() {
    let roots = Roots::flowing().await;
    let n = roots.open(NETWORK).await;
    roots.approve(n).await;
    roots.settled().await;
    roots.apply(&roots.set(n)).await;
    roots.settled().await;
    // over REST: as applied
    let (code, asked) = roots.asked("POST", "/v1/drift-plans", AGENT).await;
    assert_eq!((code, &asked["running"]), (200, &json!(false)), "{asked}");
    roots.settled().await;
    let clear = found(&roots, "network").await;
    assert!(clear.contains(": clear since"), "{clear}");
    // changed outside Sandcastle, and with the CLI
    let changed = json!({"version": 4, "serial": 9, "applied": "by hand"});
    let state = "network/default.tfstate";
    assert!(roots.stand.google.object(STATES, state).is_some());
    let changed = changed.to_string();
    (roots.stand.google).put(STATES, state, changed.as_bytes(), None);
    let [code, out, err] = roots.cli(&["drift-plan"]).await;
    assert_eq!(code, "0", "{err}");
    roots.settled().await;
    let drifted = found(&roots, "network").await;
    assert!(drifted.contains("**drifted**"), "{drifted}");
    let run = roots.executions("drift-run").last().unwrap().args[4].clone();
    assert!(out.contains(&run), "{out}");

    // its output: an account of `allow`'s, and no other's
    let path = format!("/v1/drift-plans/{run}/network");
    assert!(drifted.contains(&path), "{drifted}");
    let token = exchange(&roots.serve.router, AGENT).await;
    let read = |token: String| {
        let (router, path) = (roots.serve.router.clone(), path.clone());
        async move { rest(&router, "GET", &path, &token, Value::Null).await }
    };
    let (code, output) = read(token.clone()).await;
    assert_eq!((code, &output["state"]), (200, &json!("drifted")));
    assert!(output["output"].as_str().unwrap().contains("line 100"));
    let without = config().replace("[demo-agent, demo-approver]", "[demo-approver]");
    roots.stand.approve_config(&without);
    assert_eq!(read(token).await.0, 401);
    assert_eq!(read("none".into()).await.0, 401);
}

/// Each repository of the roots is read with its own token, which reads it
/// alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_drift_reads_each_repository_with_its_own_token() {
    let roots = Roots::flowing().await;
    let second = "  - {name: greeting, repo: demo/hello, path: infra}\n";
    let with = format!("{}{second}", config());
    roots.stand.approve_config(&with);
    let (code, asked) = roots.asked("POST", "/v1/drift-plans", AGENT).await;
    assert_eq!(code, 200, "{asked}");
    roots.settled().await;
    let run = roots.executions("drift-run").pop().unwrap();
    assert_eq!(run.env.keys().collect::<Vec<_>>(), [TOKENS_VAR]);
    let given: BTreeMap<String, String> = serde_json::from_str(&run.env[TOKENS_VAR]).unwrap();
    assert_eq!(given.keys().collect::<Vec<_>>(), ["demo/hello", PLATFORM]);
    assert_ne!(given["demo/hello"], given[PLATFORM]);
    let tokens = roots.stand.tokens().await;
    let mut read = Vec::new();
    for token in tokens["tokens"].as_array().unwrap() {
        let asked = token["reads"].as_array().unwrap().iter();
        for request in asked.filter_map(|r| r["request"].as_str()) {
            if let Some((repo, _)) = request
                .strip_prefix("GET /repos/")
                .and_then(|r| r.split_once("/tarball/"))
            {
                assert_eq!(token["scope"]["repositories"], json!([repo]));
                let only = json!({"contents": "read"});
                assert_eq!(token["scope"]["permissions"], only);
                read.push(repo.to_owned());
            }
        }
    }
    // the first day's run, then this one's two
    assert_eq!(read.len(), 3, "{read:?}");
    assert!(read.contains(&"demo/hello".to_owned()), "{read:?}");
}

/// A start Cloud Run refuses is answered 502, not 500; the run claimed is
/// settled by the ticks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_drift_that_does_not_start_is_answered_unavailable() {
    let roots = Roots::flowing().await;
    (roots.stand.google.run).fail_runs(StatusCode::SERVICE_UNAVAILABLE);
    let (code, refused) = roots.asked("POST", "/v1/drift-plans", AGENT).await;
    assert_eq!(code, 502, "{refused}");
    assert_eq!(refused["code"], "github_unavailable", "{refused}");
}
