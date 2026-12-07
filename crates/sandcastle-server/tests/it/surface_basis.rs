//! A basis given over MCP and REST (PRD §6.1, §6.5, §6.6) on the real router
//! and core: the in-memory Store, the clock the test moves, the GitHub
//! double (its issues and pull requests) and the double of the bot's
//! comments. A command with a basis is the one a comment on it gives (the
//! name from it, the binding, a PR's branches, `fork_pr`), and writes one
//! comment of its own on the basis, edited by `serve`'s pass until it shows
//! its seq's end; a command without a basis, or refused, writes none.

use crate::common;

use std::sync::Arc;

use axum::{body::Body, http::Request};
use common::{
    APPROVER, BASE, Harness, KEY, assets_config, comment_event, deliver_to, sha, token_for,
};
use sandcastle_core::{providers::IssueComment, replies::marker, staging::Status};
use serde_json::{Value, json};

mod collision;
mod refusals;
mod replay;

const REPO: &str = "demo/hello";
const HEAD: &str = "pr-greeting";
const AGENT: &str = "demo-agent";

/// The harness with a third service, `site` (an asset of `demo/site`), issue
/// #1 of [`REPO`], PR #3 open from its branch [`HEAD`] (which `demo/web` and
/// the stack's `demo/infra` have too, `demo/site` not) and PR #5 from a
/// fork; demo-agent may only read [`REPO`].
fn harness() -> Harness {
    let config = assets_config("{STAGING: everyone}");
    let h = Harness::with_config("test", Arc::default(), &config);
    for repo in ["hello", "web", "infra"] {
        h.github
            .set_branch(&format!("demo/{repo}"), HEAD, &sha(&format!("{repo}-pr")));
    }
    h.github.set_pull_from(REPO, 3, HEAD);
    h.github.set_pull(REPO, 5, &sha("fork-head"), true);
    h.github.issues.lock().unwrap().insert((REPO.into(), 1));
    h.comments.permit(REPO, AGENT, "read");
    h
}

/// A REST call as demo-agent with the `Idempotency-Key` `key`: the status
/// and the JSON answer.
async fn rest(
    h: &Harness,
    method: &str,
    path: &str,
    key: Option<&str>,
    body: Option<Value>,
) -> (u16, Value) {
    rest_as(h, AGENT, method, path, key, body).await
}

/// The same as `login`.
async fn rest_as(
    h: &Harness,
    login: &str,
    method: &str,
    path: &str,
    key: Option<&str>,
    body: Option<Value>,
) -> (u16, Value) {
    let token = token_for(KEY, login, BASE, 4_000_000_000);
    let mut request = Request::builder()
        .method(method)
        .uri(format!("/v1{path}"))
        .header("authorization", format!("Bearer {token}"));
    if let Some(key) = key {
        request = request.header("idempotency-key", key);
    }
    let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
    let (status, text) = h.send(request.body(body).unwrap()).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// The one comment on issue or PR `number` of the command of request `id`
/// given over MCP, REST or the CLI.
fn comment(h: &Harness, number: u64, id: &str) -> IssueComment {
    let marker = marker(&format!("request-{id}"));
    let all = h.comments.on(REPO, number);
    let ours: Vec<_> = all.iter().filter(|c| c.body.ends_with(&marker)).collect();
    let [ours] = ours.as_slice() else {
        panic!("{all:#?}")
    };
    (*ours).clone()
}

/// The YAML block of a comment, as JSON.
fn yaml(comment: &IssueComment) -> Value {
    let (_, block) = comment.body.split_once("```yaml\n").expect(&comment.body);
    let (block, _) = block.split_once("```").unwrap();
    serde_yaml::from_str(block).unwrap()
}

fn posts(h: &Harness) -> usize {
    *h.comments.posts.lock().unwrap()
}

fn pinned(requested: &str, sha: &str) -> Value {
    json!({"requested": requested, "sha": sha})
}

/// How many times GitHub was asked for the head of PR `number` of [`REPO`].
fn head_reads(h: &Harness, number: u64) -> usize {
    let asked = (REPO.to_owned(), format!("#{number}"));
    let resolves = h.github.resolves.lock().unwrap();
    resolves.iter().filter(|r| **r == asked).count()
}

#[tokio::test]
async fn a_pr_basis_over_rest_names_composes_binds_and_comments_through_approval_to_ready() {
    let h = harness();
    h.change_stack("infra-new");
    let create = json!({"basis": "demo/hello#3"});
    let (status, handle) = rest(&h, "POST", "/stagings", Some("k1"), Some(create.clone())).await;
    assert_eq!(status, 200, "{handle}");
    assert_eq!(
        handle,
        json!({"name": "hello-3", "seq": 1, "request_id": "k1"})
    );
    // the PR's head is read once, for the fork check and the composition
    // alike; a replay reads nothing
    assert_eq!(head_reads(&h, 3), 1);
    let again = rest(&h, "POST", "/stagings", Some("k1"), Some(create)).await;
    assert_eq!(again, (status, handle));
    assert_eq!(head_reads(&h, 3), 1);
    let receipt = h.receipt("k1");
    assert_eq!(
        receipt["command"],
        json!({"op": "up", "name": "hello-3", "overrides": {}, "basis": "demo/hello#3", "pull": false})
    );
    let get = h.get("hello-3").await.unwrap();
    assert_eq!(get["basis"], "demo/hello#3");
    let pr = |repo: &str| pinned(HEAD, &sha(&format!("{repo}-pr")));
    let site = pinned("main", &h.github.branch("demo/site", "main"));
    assert_eq!(
        get["composition"],
        json!({"hello": pr("hello"), "web": pr("web"), "site": site})
    );
    // one comment, as the bot, showing the seq
    let posted = comment(&h, 3, "k1");
    assert!(
        posted
            .body
            .starts_with("> create hello-3 by demo-agent over REST\n"),
        "{}",
        posted.body
    );
    assert_eq!(yaml(&posted)["seq"], 1);
    assert_eq!(posts(&h), 1);

    let waiting = h.run("hello-3", 1).await;
    assert_eq!(waiting.status, Status::AwaitingApproval);
    h.ops.publish().await;
    let shown = comment(&h, 3, "k1");
    assert_eq!(shown.id, posted.id);
    assert_eq!(yaml(&shown)["status"], "awaiting_approval");
    let approval = waiting.approval.unwrap();
    assert_eq!(h.approve_as(APPROVER, &approval.id).await.0, 200);
    assert_eq!(h.run("hello-3", 1).await.status, Status::Ready);
    h.ops.publish().await;
    let ended = comment(&h, 3, "k1");
    assert_eq!(ended.id, posted.id);
    assert_eq!(yaml(&ended), h.get("hello-3").await.unwrap());
    assert_eq!(yaml(&ended)["status"], "ready");
    let (_, rest_get) = rest(&h, "GET", "/stagings/hello-3", None, None).await;
    assert_eq!(rest_get["basis"], "demo/hello#3");
    assert_eq!(
        h.wait("hello-3", 1, 0).await.unwrap()["basis"],
        "demo/hello#3"
    );
    let (_, listed) = rest(&h, "GET", "/stagings", None, None).await;
    assert_eq!(listed["stagings"][0]["basis"], "demo/hello#3");
    assert_eq!(listed, h.list().await.unwrap());
    // no comment is edited after its end
    let edits = h.comments.edits.lock().unwrap().len();
    h.ops.publish().await;
    assert_eq!(h.comments.edits.lock().unwrap().len(), edits);

    // an update with the basis and an override: its own comment; the
    // create's is left as it was
    let update = json!({"basis": "demo/hello#3", "overrides": {"web": "main"}});
    let (status, handle) = rest(&h, "POST", "/stagings", Some("k2"), Some(update)).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(2)));
    let main = pinned("main", &h.github.branch("demo/web", "main"));
    assert_eq!(
        h.get("hello-3").await.unwrap()["composition"],
        json!({"hello": pr("hello"), "web": main, "site": site})
    );
    assert_eq!(h.run("hello-3", 2).await.status, Status::Ready);
    h.ops.publish().await;
    assert_eq!(yaml(&comment(&h, 3, "k2"))["status"], "ready");
    assert_eq!(yaml(&comment(&h, 3, "k2"))["seq"], 2);
    assert_eq!(comment(&h, 3, "k1"), ended);

    // a destroy with the basis: its own comment, ending on destroyed
    let path = "/stagings/hello-3?basis=demo%2Fhello%233";
    let (status, handle) = rest(&h, "DELETE", path, Some("k3"), None).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(3)), "{handle}");
    assert_eq!(h.run("hello-3", 3).await.status, Status::Destroyed);
    h.ops.publish().await;
    assert_eq!(yaml(&comment(&h, 3, "k3"))["status"], "destroyed");
    assert_eq!(h.comments.on(REPO, 3).len(), 3);
}

#[tokio::test]
async fn an_issue_basis_over_mcp_takes_default_branches_and_comments_on_the_issue() {
    let h = harness();
    let created = h
        .call(
            "create_staging",
            json!({"basis": "demo/hello#1", "request_id": "m1"}),
        )
        .await
        .unwrap();
    assert_eq!(created["name"], "hello-1");
    let get = h.get("hello-1").await.unwrap();
    assert_eq!(get["basis"], "demo/hello#1");
    let main = |repo: &str| pinned("main", &h.github.branch(repo, "main"));
    assert_eq!(
        get["composition"],
        json!({"hello": main(REPO), "web": main("demo/web"), "site": main("demo/site")})
    );
    assert!(
        comment(&h, 1, "m1")
            .body
            .starts_with("> create hello-1 by demo-agent over MCP\n")
    );
    let listed = h.list().await.unwrap();
    assert_eq!(listed["stagings"][0]["basis"], "demo/hello#1");

    // `list` by comment shows each live staging's basis, or null
    h.comments.permit(REPO, AGENT, "write");
    h.create("plain", json!({})).await.unwrap();
    let event = comment_event(9001, REPO, 1, "sandcastle list", h.now());
    assert_eq!(deliver_to(h.router.clone(), &event).await, 202);
    let reply = h.comments.on(REPO, 1);
    let reply = reply.iter().find(|c| c.body.ends_with(&marker("9001")));
    let shown = yaml(reply.unwrap());
    assert_eq!(shown["stagings"][0]["basis"], "demo/hello#1");
    assert_eq!(shown["stagings"][1]["name"], "plain");
    assert_eq!(shown["stagings"][1]["basis"], Value::Null);
}

#[tokio::test]
async fn an_update_with_a_basis_leaves_an_unbound_staging_unbound_and_comments_there() {
    let h = harness();
    h.create("plain", json!({})).await.unwrap();
    let update = json!({"name": "plain", "basis": "demo/hello#1"});
    let (status, handle) = rest(&h, "POST", "/stagings", Some("u1"), Some(update)).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(2)), "{handle}");
    assert_eq!(h.get("plain").await.unwrap()["basis"], Value::Null);
    assert_eq!(h.list().await.unwrap()["stagings"][0]["basis"], Value::Null);
    assert_eq!(yaml(&comment(&h, 1, "u1"))["seq"], 2);
}

#[tokio::test]
async fn a_command_without_a_basis_writes_no_comment_even_on_a_bound_staging() {
    let h = harness();
    let create = json!({"basis": "demo/hello#3"});
    assert_eq!(
        rest(&h, "POST", "/stagings", None, Some(create)).await.0,
        200
    );
    assert_eq!(posts(&h), 1);
    let update = json!({"name": "hello-3", "overrides": {"web": "main"}});
    let (status, handle) = rest(&h, "POST", "/stagings", None, Some(update)).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(2)));
    h.create("plain", json!({})).await.unwrap();
    h.run("hello-3", 2).await;
    h.ops.publish().await;
    assert_eq!(h.comments.on(REPO, 3).len(), 1);
    assert_eq!(posts(&h), 1);
    let (status, _) = rest(&h, "DELETE", "/stagings/hello-3", None, None).await;
    assert_eq!(status, 200);
    h.ops.publish().await;
    assert_eq!(posts(&h), 1);
}

#[tokio::test]
async fn a_surface_comment_shows_needs_attention_while_a_lock_holds_its_seq_then_its_end() {
    let h = harness();
    let create = json!({"basis": "demo/hello#1"});
    assert_eq!(
        rest(&h, "POST", "/stagings", None, Some(create)).await.0,
        200
    );
    assert_eq!(h.run("hello-1", 1).await.status, Status::Ready);
    let other = h.iac.take("hello-1", "operator@laptop");
    let update = json!({"basis": "demo/hello#1", "overrides": {"web": "feature"}});
    let (status, handle) = rest(&h, "POST", "/stagings", Some("a2"), Some(update)).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(2)), "{handle}");
    let posted = comment(&h, 1, "a2");
    assert_eq!(h.run("hello-1", 2).await.status, Status::NeedsAttention);
    h.ops.publish().await;
    let held = comment(&h, 1, "a2");
    assert_eq!(held.id, posted.id);
    assert_eq!(yaml(&held)["status"], "needs_attention");
    assert_eq!(yaml(&held)["attention"]["cause"], "lock");

    let path = format!("/stagings/hello-1/unlock/{}", other.id);
    assert_eq!(
        rest_as(&h, APPROVER, "POST", &path, None, None).await.0,
        200
    );
    assert_eq!(h.run("hello-1", 2).await.status, Status::Ready);
    h.ops.publish().await;
    let ended = comment(&h, 1, "a2");
    assert_eq!(ended.id, posted.id);
    assert_eq!(
        (yaml(&ended)["seq"].clone(), yaml(&ended)["status"].clone()),
        (json!(2), json!("ready"))
    );
    let edits = h.comments.edits.lock().unwrap().len();
    h.ops.publish().await;
    assert_eq!(h.comments.edits.lock().unwrap().len(), edits);
}
