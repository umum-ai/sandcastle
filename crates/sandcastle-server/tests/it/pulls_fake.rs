//! `#<PR>` of a pull request whose head branch was deleted (PRD §6.1),
//! against the fake GitHub served in this process on the test's clock, the
//! product authenticating as the App: PR #11 of `demo/hello` is merged and
//! its branch `pr-deleted` gone, while its last head commit stays readable
//! by its SHA (GitHub's `refs/pull/11/head`). `hello=#11` resolves to that
//! commit and the staging becomes ready built from it, over MCP, REST and a
//! command by comment delivered by the fake's webhook.

use crate::common;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use common::{DELETED_HEAD_GREETING, Harness, OnFake, TOKEN, call, send};
use sandcastle_core::staging::Status;
use sandcastle_local::fake_github::USERS;
use serde_json::{Value, json};
use tower::ServiceExt;

/// The bot's reply to comment `id` on issue 1, its YAML block as JSON.
async fn reply(f: &OnFake, id: &str) -> Value {
    let (_, listed) = f.read("/repos/demo/hello/issues/1/comments").await;
    let marker = sandcastle_core::replies::marker(id);
    let all = listed.as_array().unwrap();
    let reply = all
        .iter()
        .find(|c| c["body"].as_str().unwrap().ends_with(&marker));
    let body = reply.unwrap_or_else(|| panic!("{listed:#}"))["body"]
        .as_str()
        .unwrap();
    let (_, block) = body.split_once("```yaml\n").expect(body);
    serde_yaml::from_str(block.split_once("```").unwrap().0).unwrap()
}

/// `body` posted on issue 1 of `demo/hello` as demo-agent: the comment's id,
/// once its delivery and that of the bot's reply were answered.
async fn comment(f: &mut OnFake, body: &str) -> String {
    let request = Request::post("/repos/demo/hello/issues/1/comments")
        .header("authorization", format!("Bearer {}", USERS[0].1))
        .header("content-type", "application/json")
        .body(Body::from(json!({ "body": body }).to_string()))
        .unwrap();
    let created = f.fake.clone().oneshot(request).await.unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let created = http_body_util::BodyExt::collect(created.into_body());
    let created: Value = serde_json::from_slice(&created.await.unwrap().to_bytes()).unwrap();
    let mut both = [
        f.answers.recv().await.unwrap(),
        f.answers.recv().await.unwrap(),
    ];
    both.sort();
    assert_eq!(both, [StatusCode::ACCEPTED, StatusCode::NO_CONTENT]);
    created["id"].as_u64().unwrap().to_string()
}

#[tokio::test]
async fn a_pr_whose_head_branch_was_deleted_deploys_its_last_head_on_every_surface() {
    let h = Harness::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut f = OnFake::serve(&h, h.settings.clone(), listener).await;
    let sha = f.deleted_head().await;
    let want = json!({"requested": "#11", "sha": sha});

    // MCP
    let created = json!({"name": "gm", "overrides": {"hello": "#11"}});
    let handle = call(f.router.clone(), "create_staging", created)
        .await
        .unwrap();
    assert_eq!(handle["seq"], 1);
    let ran = f.run(&h, "gm", 1).await;
    assert_eq!(ran.status, Status::Ready, "{:?}", ran.error);
    let got = call(f.router.clone(), "get_staging", json!({"name": "gm"})).await;
    assert_eq!(got.unwrap()["composition"]["hello"], want);

    // REST
    let request = Request::post("/v1/stagings")
        .header("authorization", format!("Bearer {}", *TOKEN))
        .header("idempotency-key", "gr-1")
        .body(Body::from(
            json!({"name": "gr", "overrides": {"hello": "#11"}}).to_string(),
        ))
        .unwrap();
    let (status, handle) = send(f.router.clone(), request).await;
    assert_eq!(status, 200, "{handle}");
    assert_eq!(f.run(&h, "gr", 1).await.status, Status::Ready);
    let request = Request::get("/v1/stagings/gr")
        .header("authorization", format!("Bearer {}", *TOKEN))
        .body(Body::empty())
        .unwrap();
    let (_, got) = send(f.router.clone(), request).await;
    let got: Value = serde_json::from_str(&got).unwrap();
    assert_eq!(
        (&got["status"], &got["composition"]["hello"]),
        (&json!("ready"), &want)
    );

    // by comment, delivered by the fake's webhook, its reply edited there
    let id = comment(&mut f, "sandcastle create gc hello=#11").await;
    assert_eq!(f.run(&h, "gc", 1).await.status, Status::Ready);
    f.ops.publish().await;
    let shown = reply(&f, &id).await;
    assert_eq!(
        (&shown["status"], &shown["composition"]["hello"]),
        (&json!("ready"), &want)
    );

    // each built from the PR's last head
    let greetings = h.builder.greetings();
    assert_eq!(
        greetings
            .iter()
            .filter(|g| *g == DELETED_HEAD_GREETING)
            .count(),
        3,
        "{greetings:?}"
    );
}
