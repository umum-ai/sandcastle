//! An approver's approval of a PR's root approval id by comment, over REST
//! and over MCP, on the fake GitHub served in this process: the approved
//! id gets its merge commit in a pass, made by Sandcastle; each refusal
//! changes nothing.

use crate::common::roots_world::{Branch, PLATFORM, RootsWorld};

use super::*;

use crate::common::{mcp, rpc_result};
use sandcastle_local::fake_github::USERS;

/// The approver on the fake (`SANDCASTLE_APPROVERS`), and an account of
/// `allow` that is none.
const APPROVER: usize = 2;
const AGENT: usize = 0;

/// A branch changing the root `app`.
pub(super) const APP: Branch = Branch {
    name: "change-app",
    derived: true,
    files: &[("roots/app/main.tf", "# app, changed\n")],
};

/// The world with [`APP`]'s PR opened: its number.
pub(super) async fn opened() -> (RootsWorld, u64) {
    let mut w = RootsWorld::new(&[APP], false).await;
    let n = w.open(APP.name).await;
    (w, n)
}

/// Asserts PR `n`'s reply shows its merge commit `merge` made under `id`,
/// with its head and base, and its roots waiting for their plan.
pub(super) async fn shows_merge(w: &RootsWorld, n: u64, id: &str, merge: &str) {
    let pr = w.record(n);
    let body = w.reply(n).await;
    for shown in [id, merge, &pr.head, &pr.base_sha, "`main`"] {
        assert!(body.contains(shown), "{shown}: {body}");
    }
    assert!(body.contains("The roots wait for their plan"), "{body}");
}

/// The merge commit the fake recorded as created for PR `n`, its only one.
pub(super) async fn made(w: &RootsWorld) -> Value {
    let created = w.created().await;
    let [one] = created.as_slice() else {
        panic!("{created:#?}")
    };
    one.clone()
}

#[tokio::test]
async fn roots_approve_by_comment_makes_merge_commit() {
    let (mut w, n) = opened().await;
    let id = w.id(n);
    assert_eq!(w.record(n).roots, ["app"]);
    let answer = w
        .comment(APPROVER, PLATFORM, n, &format!("sandcastle approve {id}"))
        .await;
    assert!(answer.contains(&id), "{answer}");
    assert!(w.reply(n).await.contains("Approved by `demo-approver`"));

    w.pass().await;
    let merge = made(&w).await;
    let sha = merge["sha"].as_str().unwrap();
    shows_merge(&w, n, &id, sha).await;
    assert_eq!(w.record(n).approved.unwrap().merge.as_deref(), Some(sha));
    assert_eq!(USERS[APPROVER].0, "demo-approver");
}

#[tokio::test]
async fn roots_approve_over_rest_makes_merge_commit() {
    let (w, n) = opened().await;
    let id = w.id(n);
    let (status, answer) = w.rest_approve(APPROVER, &id).await;
    assert_eq!(status, 200, "{answer}");
    let pr = w.record(n);
    assert_eq!(
        answer,
        json!({
            "id": id, "basis": format!("{PLATFORM}#{n}"), "head": pr.head, "base": "main",
            "base_sha": pr.base_sha, "roots": ["app"], "by": "demo-approver",
        })
    );
    w.pass().await;
    let merge = made(&w).await;
    shows_merge(&w, n, &id, merge["sha"].as_str().unwrap()).await;
}

/// Asserts nothing of PR `n` changed since `reply`, also after a pass: not
/// approved, no commit made, the same reply.
pub(super) async fn unchanged(w: &RootsWorld, n: u64, reply: &str) {
    assert_eq!(w.record(n).approved, None);
    assert_eq!(w.reply(n).await, reply);
    w.pass().await;
    assert_eq!(w.created().await, [] as [Value; 0]);
    assert_eq!(w.record(n).approved, None);
    assert_eq!(w.reply(n).await, reply);
}

#[tokio::test]
async fn roots_approve_over_mcp_refused() {
    let (w, n) = opened().await;
    let (id, before) = (w.id(n), w.reply(n).await);
    let token = w.token(APPROVER);
    let rpc = async |method: &str, params: Value| {
        let request = mcp(Some(&token), method, params);
        let (status, body) = send(w.f.router.clone(), request).await;
        assert_eq!(status, 200, "{body}");
        rpc_result(&body)
    };
    // no tool approves, and a call of one is an error
    let tools = rpc("tools/list", json!({})).await;
    let tools = tools["result"]["tools"].as_array().unwrap().clone();
    assert_ne!(tools, [] as [Value; 0]);
    assert!(
        tools
            .iter()
            .all(|t| !t["name"].as_str().unwrap().contains("approve")),
        "{tools:#?}"
    );
    let called = rpc(
        "tools/call",
        json!({"name": "approve", "arguments": {"id": id}}),
    )
    .await;
    assert!(
        called["error"].is_object() || called["result"]["isError"] == true,
        "{called}"
    );
    unchanged(&w, n, &before).await;
}

#[tokio::test]
async fn roots_approve_not_approver_refused() {
    let (mut w, n) = opened().await;
    let (id, before) = (w.id(n), w.reply(n).await);
    let command = format!("sandcastle approve {id}");
    let answer = w.comment(AGENT, PLATFORM, n, &command).await;
    assert!(answer.contains("(`not_approver`)"), "{answer}");
    let (status, refused) = w.rest_approve(AGENT, &id).await;
    assert_eq!((status, &refused["code"]), (403, &json!("not_approver")));
    unchanged(&w, n, &before).await;
}

#[tokio::test]
async fn roots_approve_void_id_refused() {
    let (mut w, n) = opened().await;
    let old = w.id(n);
    w.push_delivered(n).await;
    let (new, before) = (w.id(n), w.reply(n).await);
    assert_ne!(new, old);
    let answer = w
        .comment(APPROVER, PLATFORM, n, &format!("sandcastle approve {old}"))
        .await;
    assert!(answer.contains("(`void_approval`)"), "{answer}");
    let (status, refused) = w.rest_approve(APPROVER, &old).await;
    assert_eq!((status, &refused["code"]), (409, &json!("void_approval")));
    assert_eq!(w.id(n), new);
    unchanged(&w, n, &before).await;
}
