//! The state directory: what the fake recorded, the same after a restart.

use std::sync::Arc;

use sandcastle_core::clock::ManualClock;
use serde_json::Value;

use super::hooks::{comment, log};
use super::*;

fn fake(dir: &std::path::Path) -> Router {
    let repos = demo().with_state_dir(dir.to_owned());
    let installed = Some(installation("http://127.0.0.1:9/github/webhook"));
    router_with_app(repos, None, installed, Arc::new(ManualClock::new(START)))
}

/// `GET path` with `token`: its status and its JSON.
async fn read(router: &Router, path: &str, token: &str) -> (StatusCode, Value) {
    let request = api("GET", path, token).header(header::ACCEPT, "application/json");
    let (status, _, body) = call(router, request, "").await;
    (status, serde_json::from_str(&body).unwrap_or_default())
}

/// What a restart must keep, read as a demo account (whose reads the fake
/// does not record): the tokens' record, the delivery log, the PRs, the
/// comments, the moved default branch and a pushed PR head.
async fn seen(router: &Router) -> Vec<Value> {
    let mut seen = Vec::new();
    for path in [
        "/_stand/tokens",
        "/_stand/hook-deliveries",
        "/repos/demo/hello/pulls?state=all",
        "/repos/demo/hello/issues/1/comments",
        "/repos/demo/infra-gcp",
        "/repos/demo/hello/branches/pr-greeting",
    ] {
        let (status, json) = read(router, path, USERS[0].1).await;
        assert_eq!(status, StatusCode::OK, "{path}: {json}");
        seen.push(json);
    }
    seen
}

/// A scoped token minted by `router` on the App's installation.
async fn mint(router: &Router) -> String {
    let mint = axum::http::Request::post("/app/installations/1/access_tokens").header(
        header::AUTHORIZATION,
        format!("Bearer {}", jwt(APP_ID, &APP_KEY.0, START)),
    );
    let scope = r#"{"repositories": ["infra-gcp"], "permissions": {"contents": "read"}}"#;
    let (status, _, minted) = call(router, mint, scope).await;
    assert_eq!(status, StatusCode::CREATED, "{minted}");
    let minted: Value = serde_json::from_str(&minted).unwrap();
    minted["token"].as_str().unwrap().to_owned()
}

/// Over one state directory, a scoped installation token reads (and is
/// refused outside its scope), a comment is delivered, the stand moves a
/// default branch, reopens a PR and pushes to another; a new fake on the
/// same directory serves all of it the same, and the token still reads.
#[tokio::test]
async fn a_restarted_fake_keeps_what_it_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let first = fake(dir.path());
    let token = &mint(&first).await;
    let infra = "/repos/demo/infra-gcp/commits/main";
    assert_eq!(read(&first, infra, token).await.0, StatusCode::OK);
    let outside = "/repos/demo/hello/commits/main";
    assert_eq!(read(&first, outside, token).await.0, StatusCode::NOT_FOUND);
    comment(&first, "sandcastle list").await;
    log(&first, 1).await;
    for (path, form) in [
        (
            "/_stand/repos/demo/infra-gcp/default-branch",
            "branch=module-change",
        ),
        ("/_stand/repos/demo/hello/issues/4/reopen", ""),
        ("/_stand/repos/demo/hello/pulls/3/push", ""),
    ] {
        let (status, _, body) = call(&first, post(path), form).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }
    let before = seen(&first).await;
    let [tokens, deliveries, pulls, comments, infra_gcp, pushed] = &before[..] else {
        unreachable!()
    };
    assert_eq!(tokens["tokens"][0]["reads"].as_array().unwrap().len(), 1);
    assert_eq!(tokens["tokens"][0]["refused"].as_array().unwrap().len(), 1);
    assert_eq!(deliveries.as_array().unwrap().len(), 1);
    let reopened = pulls.as_array().unwrap().iter().find(|p| p["number"] == 4);
    assert_eq!(reopened.unwrap()["state"], "open");
    assert_eq!(comments.as_array().unwrap().len(), 1);
    assert_eq!(infra_gcp["default_branch"], "module-change");
    let main = read(
        &fake(tempfile::tempdir().unwrap().path()),
        "/repos/demo/hello/branches/pr-greeting",
        USERS[0].1,
    )
    .await
    .1;
    assert_ne!(pushed["commit"]["sha"], main["commit"]["sha"], "pushed");
    drop(first);

    let second = fake(dir.path());
    assert_eq!(seen(&second).await, before);
    assert_eq!(read(&second, infra, token).await.0, StatusCode::OK);
    let id = comment(&second, "sandcastle list").await;
    assert_ne!(Some(id), comments[0]["id"].as_u64(), "a new id");
}

/// Cloud Run may start a replacement while the old instance still serves:
/// a token the old one mints after the new one started is known to the new
/// one, whose writes keep it, as do the old one's later writes keep the new
/// one's reads; a third fake on the directory knows the token and both reads.
#[tokio::test]
async fn overlapping_fakes_keep_each_others_changes() {
    let dir = tempfile::tempdir().unwrap();
    let old = fake(dir.path());
    let new = fake(dir.path());
    let token = &mint(&old).await;
    let infra = "/repos/demo/infra-gcp/commits/main";
    assert_eq!(read(&new, infra, token).await.0, StatusCode::OK, "new");
    comment(&new, "sandcastle list").await;
    assert_eq!(read(&old, infra, token).await.0, StatusCode::OK, "old");
    drop((old, new));

    let third = fake(dir.path());
    assert_eq!(read(&third, infra, token).await.0, StatusCode::OK, "third");
    let tokens = read(&third, "/_stand/tokens", USERS[0].1).await.1;
    let reads = tokens["tokens"][0]["reads"].as_array().unwrap().len();
    assert_eq!(reads, 3, "{tokens}");
    let comments = "/repos/demo/hello/issues/1/comments";
    assert_eq!(
        read(&third, comments, USERS[0].1)
            .await
            .1
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
