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

#[tokio::test]
async fn an_approver_removed_from_allow_still_manages_roots_but_cannot_read_drift_output() {
    let mut w = RootsWorld::new(&[APP]).await;
    let plans = common::root_plans::FakePlans::new();
    let current = sandcastle_core::control::current(&*w.h.store)
        .unwrap()
        .unwrap()
        .1;
    let token = crate::auth::exchanged(&w.f.router, USERS[APPROVER].1).await;
    w.h.reconfigure(&current.content.replace("demo-approver,", ""));
    let call = async |router: &axum::Router, method: &str, path: &str| {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {token}"))
            .body(axum::body::Body::empty())
            .unwrap();
        send(router.clone(), request).await.0
    };
    let router = &w.f.router;
    assert_eq!(call(router, "POST", "/v1/drift-plans").await, 200);
    let drift = drift_plan::ran(&w, &plans).await;
    let output = format!("/{}/network", drift.run);
    assert_eq!(
        drift_plan::rest(&w, "GET", Some(AGENT), &output).await.0,
        200
    );
    let output = format!("/v1/drift-plans{output}");
    assert_eq!(call(router, "GET", &output).await, 401);
    for path in [
        "/v1/stagings/demo/logs?seq=1",
        "/v1/stagings/demo/wait?seq=1",
    ] {
        assert_eq!(call(router, "GET", path).await, 401);
    }

    let n = w.open(APP.name).await;
    let router = &w.f.router;
    let approve = format!("/v1/approvals/{}", w.id(n));
    assert_eq!(call(router, "POST", &approve).await, 200);
    w.pass().await;
    let set = holding::plan_next(&w, n, &plans).await;
    let status = format!("/v1/roots/{PLATFORM}/{n}");
    let apply = format!("/v1/plan-sets/{set}/apply");
    assert_eq!(call(router, "GET", &status).await, 200);
    assert_eq!(call(router, "POST", &apply).await, 200);
    w.pass().await;
    w.h.executor.kill(&applying::apply_start(&w, &set).id);
    w.pass().await;
    let unlock = format!("/v1/root-locks/{PLATFORM}/app/unlock");
    assert_eq!(call(router, "POST", &unlock).await, 200);
    assert_eq!(holding::holder(&w, "app"), None);

    // Restore allow and remove the approver role. The same token can
    // inspect the replacement plan, but cannot apply it or release a hold.
    w.h.reconfigure(&current.content);
    let ops = common::ops_on(&w.h, w.f.ops.settings.clone(), &w.f.github);
    let removed = sandcastle_server::router(Arc::new(ops), common::KEY, None, None);
    w.pass().await;
    let next = holding::plan_next(&w, n, &plans).await;
    let apply = format!("/v1/plan-sets/{next}/apply");
    assert_eq!(call(&removed, "GET", &status).await, 200);
    assert_eq!(call(&removed, "POST", &apply).await, 403);
    assert_eq!(holding::holder(&w, "app"), None);
    assert_eq!(call(router, "POST", &apply).await, 200);
    assert_eq!(call(&removed, "POST", &unlock).await, 403);
    assert_eq!(holding::holder(&w, "app"), Some(holding::pr(n)));
}

/// A branch changing the root `app`.
pub(super) const APP: Branch = Branch {
    name: "change-app",
    base: "main",
    files: &[("roots/app/main.tf", "# app, changed\n")],
};

/// The world with [`APP`]'s PR opened: its number.
pub(super) async fn opened() -> (RootsWorld, u64) {
    let mut w = RootsWorld::new(&[APP]).await;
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
