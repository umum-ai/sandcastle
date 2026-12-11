//! The installation tokens Sandcastle mints, as the fake GitHub records
//! them: the write token, which alone makes a merge commit, and every
//! other token, each asking only for what its use needs.

use crate::common::roots_world::{PLATFORM, RootsWorld};

use super::*;

use approvals::{made, opened};
use axum::{body::Body, extract::Request};
use sandcastle_core::{
    ops::{Ops, Providers},
    process::{Cmd, Launcher, Output},
};
use sandcastle_local::{adapters::LocalExecutor, fake_github::USERS};
use std::sync::Mutex;

/// The approver on the fake.
const APPROVER: usize = 2;

/// The fake's record of the tokens it minted (`/_stand/tokens`).
pub(super) async fn minted(w: &RootsWorld) -> Vec<Value> {
    let request = Request::get("/_stand/tokens")
        .header("accept", "application/json")
        .body(Body::empty())
        .unwrap();
    let (status, record) = w.fake(request).await;
    assert_eq!(status, 200, "{record}");
    record["tokens"].as_array().unwrap().clone()
}

/// The token `serve` sent with its first request `method path`.
fn sent_with(w: &RootsWorld, method: &str, path: &str) -> String {
    let seen = w.seen.lock().unwrap().clone();
    let found = seen.iter().find(|s| s.method == method && s.path == path);
    found
        .unwrap_or_else(|| panic!("{method} {path}: {seen:#?}"))
        .token
        .clone()
}

/// `POST path` of the fake with `token` and the JSON `body`.
async fn post_with(w: &RootsWorld, token: &str, path: &str, body: &Value) -> (u16, Value) {
    let request = Request::post(path)
        .header("authorization", format!("token {token}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let (status, answer) = w.fake(request).await;
    (status.as_u16(), answer)
}

/// Opens the PR of [`approvals::APP`], approves it by comment and makes its merge commit:
/// the PR's number and the commit as the fake recorded it.
async fn merged() -> (RootsWorld, u64, Value) {
    let (mut w, n) = opened().await;
    let command = format!("sandcastle approve {}", w.id(n));
    w.comment(APPROVER, PLATFORM, n, &command).await;
    w.pass().await;
    let merge = made(&w).await;
    (w, n, merge)
}

/// A `Launcher` that records what it is asked to start, and starts nothing.
#[derive(Default)]
pub(super) struct Recording(pub(super) Mutex<Vec<Cmd>>);

#[async_trait::async_trait]
impl Launcher for Recording {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        anyhow::bail!("{cmd:?} is not run here")
    }

    async fn spawn(&self, cmd: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
        self.0.lock().unwrap().push(cmd.clone());
        Ok("4242@1".into())
    }
}

#[tokio::test]
async fn roots_write_token_makes_merge_commit() {
    let (w, _, merge) = merged().await;
    let tokens = minted(&w).await;
    // the merge commit's token: contents write alone, on the roots'
    // repositories of the PR's own installation
    let index = merge["token"].as_u64().unwrap();
    let token = &tokens[usize::try_from(index - 1).unwrap()];
    assert_eq!(token["installation"], 1);
    assert_eq!(token["permissions"], json!({"contents": "write"}));
    assert_eq!(token["scope"]["repositories"], json!([PLATFORM]));
    let write = sent_with(&w, "POST", &format!("/repos/{PLATFORM}/git/commits"));
    // it creates no commit in a repository of no root, nor of the other
    // installation's root
    let body = json!({"message": "x", "tree": merge["tree"], "parents": []});
    for repo in ["demo/infra", "demo-second/hello"] {
        let path = format!("/repos/{repo}/git/commits");
        let (status, refused) = post_with(&w, &write, &path, &body).await;
        assert!(matches!(status, 403 | 404), "{repo}: {status} {refused}");
    }
    assert_eq!(w.created().await.len(), 1);

    // a staging's execution launched since holds no installation token
    let launcher = Arc::new(Recording::default());
    let logs = tempfile::tempdir().unwrap();
    let executor = Arc::new(LocalExecutor {
        launcher: launcher.clone(),
        exe: "/usr/local/bin/sandcastle".into(),
        settings: "/etc/sandcastle/settings.yaml".into(),
        logs: logs.path().into(),
    });
    let h = &w.h;
    let ops = Ops::new(
        Providers {
            settings: w.f.ops.settings.clone(),
            store: h.store.clone(),
            github: w.f.github.clone(),
            executor,
            images: h.images.clone(),
            builder: h.build_with.clone(),
            registry: h.registry.clone(),
            state: h.iac.clone(),
            clock: h.clock.clone(),
        },
        "serve-2".into(),
    );
    let router = sandcastle_server::router(Arc::new(ops), common::KEY, None, None);
    let token = w.token(0);
    let create = json!({"name": "after", "overrides": {}});
    common::call_as(router, &token, "create_staging", create)
        .await
        .unwrap();
    let spawned = launcher.0.lock().unwrap().clone();
    let [cmd] = spawned.as_slice() else {
        panic!("{spawned:#?}")
    };
    let given: Vec<&String> = cmd.args.iter().chain(cmd.env.values()).collect();
    assert!(
        given
            .iter()
            .all(|v| !v.contains(&write) && !v.starts_with("ghs_")),
        "{cmd:?}"
    );
    assert!(cmd.env.keys().all(|k| !k.contains("TOKEN")), "{cmd:?}");
}

#[tokio::test]
async fn tokens_restricted_to_their_use() {
    let (w, n, merge) = merged().await;
    let tokens = minted(&w).await;
    let writers = [merge["token"].as_u64().unwrap()];
    let uses: Vec<Value> = [
        json!({"contents": "read", "issues": "read", "pull_requests": "read"}),
        json!({"issues": "write"}),
        json!({"contents": "write"}),
        // a root run's: the PR's repository alone
        json!({"contents": "read"}),
    ]
    .into();
    for token in &tokens {
        let permissions = &token["permissions"];
        assert!(uses.contains(permissions), "{token:#}");
        let write = permissions["contents"] == "write";
        assert_eq!(
            write,
            writers.contains(&token["id"].as_u64().unwrap()),
            "{token:#}"
        );
        for request in ["reads", "writes"]
            .iter()
            .flat_map(|k| token[k].as_array().unwrap())
        {
            assert_eq!(request["covered"], true, "{request} of {token:#}");
        }
        assert_eq!(token["refused"], json!([]), "{token:#}");
    }
    for permissions in &uses {
        assert!(
            tokens.iter().any(|t| &t["permissions"] == permissions),
            "{permissions}"
        );
    }

    // a reply with a read token, a commit with a reply token: refused
    let read = sent_with(&w, "GET", &format!("/repos/{PLATFORM}/pulls/{n}"));
    let comments = format!("/repos/{PLATFORM}/issues/{n}/comments");
    let reply = sent_with(&w, "POST", &comments);
    assert_ne!(read, reply);
    let (status, refused) = post_with(&w, &read, &comments, &json!({"body": "x"})).await;
    assert_eq!(status, 403, "{refused}");
    assert_eq!(refused["message"], "Resource not accessible by integration");
    let body = json!({"message": "x", "tree": merge["tree"], "parents": []});
    let path = format!("/repos/{PLATFORM}/git/commits");
    let (status, refused) = post_with(&w, &reply, &path, &body).await;
    assert_eq!(status, 403, "{refused}");
    assert_eq!(refused["message"], "Resource not accessible by integration");
    assert_eq!(w.created().await.len(), 1);
    assert_eq!(USERS[APPROVER].0, "demo-approver");
}
