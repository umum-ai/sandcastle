//! The pull requests created (`POST …/pulls`) and pushed to, and their
//! `pull_request` deliveries: signed, logged with their action, redelivered.

use std::sync::Arc;

use sandcastle_core::clock::ManualClock;
use serde_json::{Value, json};

use super::hooks::{Hook, as_app, fake, log};
use super::*;

/// Opens a PR of `demo/hello` from `head` into `main` with `token`.
async fn create(router: &Router, token: &str, head: &str) -> (StatusCode, Value) {
    let json = json!({"title": "A new PR", "head": head, "base": "main", "body": "Fixes #1"});
    let request = api("POST", "/repos/demo/hello/pulls", token);
    let (status, _, body) = call(router, request, &json.to_string()).await;
    (status, serde_json::from_str(&body).unwrap_or_default())
}

/// The delivery `n` (from 0, oldest first) the webhook got, once it got it:
/// its headers and payload, its signature verified with the secret.
async fn got(hook: &Hook, router: &Router, n: usize) -> (axum::http::HeaderMap, Value) {
    log(router, n + 1).await;
    let (headers, body) = hook.got.lock().unwrap()[n].clone();
    let signature = headers["x-hub-signature-256"].to_str().unwrap();
    assert!(
        sandcastle_core::webhook::verifies(b"the secret", &body, signature),
        "signed with the installation's secret"
    );
    (headers, serde_json::from_slice(&body).unwrap())
}

/// A PR created is numbered above the repository's issues and PRs, shown
/// as its read shows it, and delivered as `pull_request` `opened`, signed,
/// in the App's log with its event and action, and redeliverable.
#[tokio::test]
async fn creating_a_pr_delivers_a_signed_pull_request_opened_logged_and_redeliverable() {
    let hook = Hook::default();
    let url = hook.serve().await;
    let clock = Arc::new(ManualClock::new(START));
    let router = fake(&url, clock.clone());
    let (status, pr) = create(&router, USERS[2].1, "feature").await;
    assert_eq!(status, StatusCode::CREATED, "{pr}");
    assert_eq!(pr["number"], 12, "above #11, the last PR, and every issue");
    assert_eq!(
        (&pr["state"], &pr["head"]["ref"], &pr["base"]["ref"]),
        (&json!("open"), &json!("feature"), &json!("main"))
    );
    let (_, read) = get_from(router.clone(), "/repos/demo/hello/pulls/12").await;
    assert_eq!(serde_json::from_slice::<Value>(&read).unwrap(), pr);

    let (headers, payload) = got(&hook, &router, 0).await;
    assert_eq!(headers["x-github-event"], "pull_request");
    assert_eq!(
        (
            &payload["action"],
            &payload["number"],
            &payload["pull_request"]
        ),
        (&json!("opened"), &json!(12), &pr)
    );
    assert_eq!(payload["sender"]["login"], USERS[2].0);
    assert_eq!(payload["repository"]["full_name"], "demo/hello");
    assert_eq!(payload["installation"]["id"], 1);

    let now = clock.now();
    let (status, _, listed) = as_app(&router, "GET", "/app/hook/deliveries", now).await;
    assert_eq!(status, StatusCode::OK);
    let [entry] = listed.as_array().unwrap().clone().try_into().unwrap();
    assert_eq!(
        (&entry["event"], &entry["action"]),
        (&json!("pull_request"), &json!("opened"))
    );
    let attempts = format!("/app/hook/deliveries/{}/attempts", entry["id"]);
    let (status, _, _) = as_app(&router, "POST", &attempts, now).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let [again, _] = log(&router, 2).await.try_into().unwrap();
    assert_eq!(
        (&again["guid"], &again["redelivery"], &again["event"]),
        (&entry["guid"], &json!(true), &json!("pull_request"))
    );
    let (_, redelivered) = got(&hook, &router, 1).await;
    assert_eq!(redelivered, payload);

    // the PR is an issue to the issues API and takes comments, as its page
    let (_, issue) = get_from(router.clone(), "/repos/demo/hello/issues/12").await;
    let issue: Value = serde_json::from_slice(&issue).unwrap();
    assert_eq!(issue["title"], "A new PR");
    assert!(issue["pull_request"].is_object());
    let (_, open) = get_from(router.clone(), "/repos/demo/hello/pulls").await;
    let open: Value = serde_json::from_slice(&open).unwrap();
    assert_eq!(open[0]["number"], 12, "listed, newest first");
    let path = "/repos/demo/hello/issues/12/comments";
    let comment = json!({"body": "sandcastle create"}).to_string();
    let (status, _, _) = call(&router, api("POST", path, USERS[0].1), &comment).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, page) = get_from(router.clone(), "/demo/hello/pull/12").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        String::from_utf8(page)
            .unwrap()
            .contains("head feature, open")
    );
}

/// A push to a PR delivers `pull_request` `synchronize` with the heads
/// before and after it, sent by the PR's author.
#[tokio::test]
async fn a_push_delivers_pull_request_synchronize_with_before_and_after() {
    let hook = Hook::default();
    let url = hook.serve().await;
    let router = fake(&url, Arc::new(ManualClock::new(START)));
    let (_, before) = get_from(router.clone(), "/repos/demo/hello/pulls/3").await;
    let before: Value = serde_json::from_slice(&before).unwrap();
    let push = "/_stand/repos/demo/hello/pulls/3/push";
    let (status, _, pushed) = call(&router, post(push), "").await;
    assert_eq!(status, StatusCode::OK, "{pushed}");
    let pushed: Value = serde_json::from_str(&pushed).unwrap();

    let (headers, payload) = got(&hook, &router, 0).await;
    assert_eq!(headers["x-github-event"], "pull_request");
    assert_eq!(
        (&payload["action"], &payload["number"]),
        (&json!("synchronize"), &json!(3))
    );
    assert_eq!(payload["before"], before["head"]["sha"]);
    assert_eq!(payload["after"], pushed["sha"]);
    assert_eq!(payload["pull_request"]["head"]["sha"], pushed["sha"]);
    assert_eq!(payload["sender"]["login"], USERS[0].0);
    let [entry] = log(&router, 1).await.try_into().unwrap();
    assert_eq!(
        (&entry["event"], &entry["action"]),
        (&json!("pull_request"), &json!("synchronize"))
    );
}

/// GitHub's refusals: 401 for a token the fake does not know, 422 for a
/// head or base that is no branch, the same head and base, or a second open
/// PR from that head into that base; nothing created or delivered.
#[tokio::test]
async fn creating_a_pr_is_refused_for_a_bad_token_a_missing_branch_or_one_already_open() {
    let router = fake(
        "http://127.0.0.1:9/github/webhook",
        Arc::new(ManualClock::new(START)),
    );
    assert_eq!(
        create(&router, "gho_unknown", "feature").await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, refusal) = create(&router, USERS[0].1, "no-such-branch").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refusal["message"], "Validation Failed");
    assert_eq!(refusal["errors"][0]["field"], "head");
    for head in ["main", "pr-greeting"] {
        let (status, refusal) = create(&router, USERS[0].1, head).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{head}: {refusal}"
        );
    }
    let json = json!({"title": "t", "head": "feature", "base": "nope"}).to_string();
    let request = api("POST", "/repos/demo/hello/pulls", USERS[0].1);
    let (status, _, refusal) = call(&router, request, &json).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(refusal.contains("\"field\":\"base\""), "{refusal}");
    let (_, missing) = get_from(router.clone(), "/repos/demo/hello/pulls/12").await;
    assert_eq!(
        serde_json::from_slice::<Value>(&missing).unwrap()["message"],
        "Not Found"
    );
    // an installation's token creates, as the bot
    let token = installation_token(&router, START).await;
    let (status, pr) = create(&router, &token, "demo:feature").await;
    assert_eq!((status, &pr["number"]), (StatusCode::CREATED, &json!(12)));
}

/// A PR created, and the pushes to it, are in the kept state: a restarted
/// fake serves it at the same head and numbers the next one above it.
#[tokio::test]
async fn a_restarted_fake_keeps_the_prs_created_and_their_pushes() {
    let dir = tempfile::tempdir().unwrap();
    let kept = || {
        let repos = demo().with_state_dir(dir.path()).unwrap();
        router_with_app(repos, None, None, Arc::new(ManualClock::new(START)))
    };
    let first = kept();
    let (status, _) = create(&first, USERS[0].1, "feature").await;
    assert_eq!(status, StatusCode::CREATED);
    let push = "/_stand/repos/demo/hello/pulls/12/push";
    assert_eq!(call(&first, post(push), "").await.0, StatusCode::OK);
    let (_, before) = get_from(first, "/repos/demo/hello/pulls/12").await;

    let again = kept();
    let (status, after) = get_from(again.clone(), "/repos/demo/hello/pulls/12").await;
    assert_eq!(status, StatusCode::OK);
    let (before, after): (Value, Value) = (
        serde_json::from_slice(&before).unwrap(),
        serde_json::from_slice(&after).unwrap(),
    );
    assert_eq!(after["head"]["sha"], before["head"]["sha"]);
    assert_eq!(
        (&after["title"], &after["commits"]),
        (&json!("A new PR"), &json!(2))
    );
    let (status, next) = create(&again, USERS[0].1, "slow-build").await;
    assert_eq!((status, &next["number"]), (StatusCode::CREATED, &json!(13)));
}
