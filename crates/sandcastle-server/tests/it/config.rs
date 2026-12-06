//! The config from the control repository (PRD §12): only the approved
//! config (`config/current`) is in effect, read at each use by every call,
//! execution and pass; each reconciler pass makes the head's file pending
//! (or withdraws it); approvers approve it over REST, outside `allow` and
//! before anything is approved; never over MCP.

use crate::common;
use std::fmt::Write as _;

use std::{sync::Arc, time::Duration};

use axum::{Router, body::Body, http::Request};
use common::{
    APPROVER, BASE, CONFIG, CONTROL_PATH, CONTROL_REPO, GITHUB_USERS, Harness, KEY, TOKEN, TTL,
    Tree, block, browser, call_as, mcp, push_config, send, sha, ticks_until, token_for,
};
use sandcastle_core::{
    config::{config_id, file_link},
    control::{self, Current},
    staging::Status,
};
use serde_json::{Value, json};
use sha2::Digest as _;

/// A REST answer: its status and JSON body.
#[derive(Debug)]
struct Reply {
    status: u16,
    body: Value,
}

impl Reply {
    fn ok(self) -> Value {
        assert_eq!(self.status, 200, "{self:?}");
        self.body
    }

    /// Asserts the error `code` under `status`; its message.
    fn error(&self, status: u16, code: &str) -> String {
        assert_eq!(
            (self.status, self.body["code"].as_str()),
            (status, Some(code)),
            "{self:?}"
        );
        self.body["message"].as_str().unwrap().to_owned()
    }
}

async fn rest(router: &Router, token: &str, method: &str, path: &str, body: Value) -> Reply {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json");
    let body = match body {
        Value::Null => Body::empty(),
        body => Body::from(body.to_string()),
    };
    let (status, text) = send(router.clone(), request.body(body).unwrap()).await;
    let body = serde_json::from_str(&text).unwrap_or(Value::String(text));
    Reply { status, body }
}

/// A token of the approver, second-agent.
fn approver() -> String {
    token_for(KEY, APPROVER, BASE, 4_000_000_000)
}

/// The config text of instance `test`.
fn text(config: &str) -> String {
    config.replace("{instance}", "test")
}

/// The harness's config with `from` replaced by `to`, of instance `test`.
fn changed(from: &str, to: &str) -> String {
    let changed = text(CONFIG).replace(from, to);
    assert_ne!(changed, text(CONFIG), "{from} is not in the config");
    changed
}

async fn configs(router: &Router) -> Value {
    rest(router, &approver(), "GET", "/v1/config", Value::Null)
        .await
        .ok()
}

async fn approve(router: &Router, id: &str) -> Reply {
    let path = format!("/v1/config/{id}");
    rest(router, &approver(), "POST", &path, Value::Null).await
}

async fn create(router: &Router, token: &str, name: &str, overrides: Value) -> Reply {
    let body = json!({"name": name, "overrides": overrides});
    rest(router, token, "POST", "/v1/stagings", body).await
}

/// A reconciler pass of `sandcastle reconcile` over `ops`.
async fn pass(ops: &sandcastle_core::ops::Ops) {
    sandcastle_server::reconcile(ops).await;
}

/// The record `config/current`.
fn current(h: &Harness) -> Current {
    control::current(&*h.store).unwrap().unwrap().1
}

/// The view `{id, commit}` of the config `text` pushed by `push_config`.
fn view(text: &str) -> Value {
    let id = config_id(text.as_bytes());
    json!({"id": id, "commit": sha(&format!("control-{id}"))})
}

/// An MCP tool call's HTTP status with `token`.
async fn mcp_status(router: &Router, token: &str, tool: &str) -> u16 {
    let params = json!({"name": tool, "arguments": {}});
    send(router.clone(), mcp(Some(token), "tools/call", params))
        .await
        .0
}

const fn exchange(subject: &str) -> [(&str, &str); 3] {
    [
        (
            "grant_type",
            "urn:ietf:params:oauth:grant-type:token-exchange",
        ),
        ("subject_token", subject),
        (
            "subject_token_type",
            "urn:ietf:params:oauth:token-type:access_token",
        ),
    ]
}

const ONLY_DEMO: (&str, &str) = ("allow: [demo-agent, second-agent]", "allow: [demo-agent]");

/// A fresh instance (nothing approved) answers health, both metadata
/// documents and `/authorize`; a staging operation of an approver's valid
/// token is refused `no_config` over REST and MCP. An approver outside the
/// head's `allow` gets a token by exchange and by the browser flow, sees
/// the pending config the background's first pass made, approves it, and
/// then demo-agent (in `allow`) creates.
#[tokio::test]
async fn a_fresh_instance_is_approved_by_an_approver_outside_allow_and_then_admits() {
    let config = changed(ONLY_DEMO.0, ONLY_DEMO.1);
    let h = Harness::fresh(&config);
    for path in [
        "/v1/health",
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-authorization-server",
    ] {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let (status, body) = send(h.router.clone(), request).await;
        assert_eq!(status, 200, "{path}: {body}");
    }
    browser::consent(&mut browser::Browser::new(&h.router)).await;
    let message = create(&h.router, &approver(), "demo", json!({}))
        .await
        .error(409, "no_config");
    assert!(message.contains("approve"), "{message}");
    let tool = call_as(h.router.clone(), &approver(), "list_stagings", json!({})).await;
    assert!(tool.unwrap_err().starts_with("no_config:"));
    let refused = call_as(
        h.router.clone(),
        &TOKEN,
        "create_staging",
        json!({"name": "demo"}),
    );
    assert!(refused.await.unwrap_err().starts_with("no_config:"));
    assert_eq!(
        configs(&h.router).await,
        json!({"current": null, "pending": null})
    );

    // by exchange and by the browser flow, outside allow
    let (status, body) = browser::post_token(&h.router, &exchange(GITHUB_USERS[1].0)).await;
    assert_eq!(status, 200, "{body}");
    let exchanged = body["access_token"].as_str().unwrap().to_owned();
    let mut b = browser::Browser::new(&h.router);
    let params = browser::flow(&h, &mut b, APPROVER).await;
    let (status, body) = browser::redeem(&h.router, &params["code"], &[]).await;
    assert_eq!(status, 200, "{body}");
    let flowed = body["access_token"].as_str().unwrap().to_owned();

    let _background = h.serve_background();
    h.clock.until_sleeping(1).await;
    let id = config_id(config.as_bytes());
    for token in [&exchanged, &flowed] {
        let seen = rest(&h.router, token, "GET", "/v1/config", Value::Null)
            .await
            .ok();
        assert_eq!(seen["current"], Value::Null);
        assert_eq!(seen["pending"]["id"], id.as_str());
        assert_eq!(seen["pending"]["problems"], json!([]));
    }
    let path = format!("/v1/config/{id}");
    let approved = rest(&h.router, &flowed, "POST", &path, Value::Null)
        .await
        .ok();
    assert_eq!(approved, view(&config));
    assert_eq!(
        create(&h.router, &TOKEN, "demo", json!({})).await.ok()["seq"],
        1
    );
}

/// With an approved config whose `allow` lists only demo-agent, the
/// approver views the configs and approves waiting `IaC`, and its same token
/// is refused every staging operation over REST (401) and MCP; demo-agent
/// views the configs and creates.
#[tokio::test]
async fn an_approver_outside_allow_views_and_approves_and_runs_no_staging_operation() {
    let config = changed(ONLY_DEMO.0, ONLY_DEMO.1);
    let h = Harness::with_config("test", Arc::default(), &config);
    h.change_stack("infra-new");
    assert_eq!(
        create(&h.router, &TOKEN, "demo", json!({})).await.ok()["seq"],
        1
    );
    let waiting = h.run("demo", 1).await;
    assert_eq!(waiting.status, Status::AwaitingApproval);
    let id = waiting.approval.unwrap().id;

    let token = approver();
    let expected = json!({"current": view(&config), "pending": null});
    for t in [&token, &*TOKEN] {
        let seen = rest(&h.router, t, "GET", "/v1/config", Value::Null)
            .await
            .ok();
        assert_eq!(seen, expected);
    }
    let path = format!("/v1/approvals/{id}");
    let approved = rest(&h.router, &token, "POST", &path, Value::Null)
        .await
        .ok();
    assert_eq!(approved["restarted"], json!([{"name": "demo", "seq": 1}]));
    for (method, path, body) in [
        ("GET", "/v1/stagings", Value::Null),
        ("POST", "/v1/stagings", json!({"name": "other"})),
        ("GET", "/v1/stagings/demo", Value::Null),
        ("DELETE", "/v1/stagings/demo", Value::Null),
    ] {
        rest(&h.router, &token, method, path, body)
            .await
            .error(401, "unauthorized");
    }
    for tool in ["list_stagings", "create_staging"] {
        assert_eq!(mcp_status(&h.router, &token, tool).await, 401);
    }
    assert_eq!(
        create(&h.router, &TOKEN, "other", json!({})).await.ok()["seq"],
        1
    );
}

/// `config/current` records the approved config's id, commit and content.
/// A pushed change alters nothing until approved: the views and the
/// behaviour stay; after a pass it is pending with its id, commit, link to
/// the file at that commit, and problems.
#[tokio::test]
async fn a_pushed_change_is_pending_after_a_pass_and_in_effect_only_once_approved() {
    let h = Harness::new();
    let first = current(&h);
    let id = config_id(text(CONFIG).as_bytes());
    let commit = sha(&format!("control-{id}"));
    assert_eq!(
        first,
        Current {
            id: id.clone(),
            commit: commit.clone(),
            content: text(CONFIG),
        }
    );
    let before = configs(&h.router).await;
    assert_eq!(
        before,
        json!({"current": view(&text(CONFIG)), "pending": null})
    );

    let limited = changed("stagings: 3", "stagings: 1");
    let pushed = push_config(&h.github, &h.settings, &limited);
    assert_eq!(configs(&h.router).await, before);
    create(&h.router, &TOKEN, "one", json!({})).await.ok();
    create(&h.router, &TOKEN, "two", json!({})).await.ok();

    pass(&h.ops).await;
    let pending = config_id(limited.as_bytes());
    let link = file_link(&h.settings.github, CONTROL_REPO, &pushed, CONTROL_PATH);
    assert!(link.ends_with(&format!("/{CONTROL_REPO}/blob/{pushed}/{CONTROL_PATH}")));
    assert_eq!(
        configs(&h.router).await,
        json!({"current": view(&text(CONFIG)),
               "pending": {"id": pending, "commit": pushed, "link": link, "problems": []}})
    );
    assert_eq!(current(&h), first);
    // still the limit of 3
    create(&h.router, &TOKEN, "three", json!({})).await.ok();
}

/// A separate reconciler (`sandcastle reconcile`) and the serving router
/// share one Store: once its pass supersedes the pending A by B, the router
/// shows B and refuses A as `stale_config`, also once rebuilt.
#[tokio::test]
async fn a_pass_of_another_process_supersedes_the_pending_config_for_the_router() {
    let mut h = Harness::new();
    let reconciler = h.new_ops();
    let a = changed("stagings: 3", "stagings: 2");
    let b = changed("stagings: 3", "stagings: 1");
    push_config(&h.github, &h.settings, &a);
    pass(&reconciler).await;
    let (id_a, id_b) = (config_id(a.as_bytes()), config_id(b.as_bytes()));
    assert_eq!(configs(&h.router).await["pending"]["id"], id_a.as_str());
    push_config(&h.github, &h.settings, &b);
    pass(&reconciler).await;
    for restarted in [false, true] {
        if restarted {
            h.restart();
        }
        assert_eq!(configs(&h.router).await["pending"]["id"], id_b.as_str());
        let message = approve(&h.router, &id_a).await.error(409, "stale_config");
        assert!(message.contains(&id_a), "{message}");
    }
    assert_eq!(current(&h).content, text(CONFIG));
    assert_eq!(approve(&h.router, &id_b).await.ok()["id"], id_b.as_str());
}

/// With A current and B pending, the head returning to A's bytes at a later
/// commit withdraws B at the next pass: nothing is pending, B is refused
/// `stale_config`, and A keeps its approved commit.
#[tokio::test]
async fn the_head_back_at_the_current_bytes_withdraws_the_pending_config() {
    let h = Harness::new();
    let a = current(&h);
    let b = changed("stagings: 3", "stagings: 1");
    push_config(&h.github, &h.settings, &b);
    pass(&h.ops).await;
    let id_b = config_id(b.as_bytes());
    assert_eq!(configs(&h.router).await["pending"]["id"], id_b.as_str());

    let later = sha("control-revert");
    assert_ne!(later, a.commit);
    let tree = Tree::from([(CONTROL_PATH.into(), (a.content.clone(), false))]);
    h.github.set_commit(CONTROL_REPO, "main", &later, tree);
    pass(&h.ops).await;
    assert_eq!(
        configs(&h.router).await,
        json!({"current": {"id": a.id, "commit": a.commit}, "pending": null})
    );
    approve(&h.router, &id_b).await.error(409, "stale_config");
    assert_eq!(current(&h), a);
}

/// An approval held after it judged the pending A, while another reconciler
/// publishes B, is refused `stale_config` once released: the previous
/// config stays current.
#[tokio::test]
async fn an_approval_overtaken_by_a_pass_is_refused_stale() {
    let h = Harness::new();
    let before = current(&h);
    let a = changed("stagings: 3", "stagings: 2");
    let b = changed("stagings: 3", "stagings: 1");
    push_config(&h.github, &h.settings, &a);
    pass(&h.ops).await;
    let id_a = config_id(a.as_bytes());
    let (reached, release) = h.faults.hold("config-approval-after-read");
    let approval = tokio::spawn({
        let router = h.router.clone();
        let id = id_a.clone();
        async move { approve(&router, &id).await }
    });
    reached.await.unwrap();
    push_config(&h.github, &h.settings, &b);
    pass(&h.new_ops()).await;
    release.send(()).unwrap();
    approval.await.unwrap().error(409, "stale_config");
    assert_eq!(current(&h), before);
    let seen = configs(&h.router).await;
    assert_eq!(seen["current"], view(&text(CONFIG)));
    assert_eq!(seen["pending"]["id"], config_id(b.as_bytes()).as_str());
}

/// An approval of A held after it judged A, while another reconciler
/// publishes B and B is approved, is refused `stale_config` once released:
/// it never overwrites the newer approval.
#[tokio::test]
async fn an_older_approval_never_overwrites_a_newer_one() {
    let h = Harness::new();
    let a = changed("stagings: 3", "stagings: 2");
    let b = changed("stagings: 3", "stagings: 1");
    push_config(&h.github, &h.settings, &a);
    pass(&h.ops).await;
    let (reached, release) = h.faults.hold("config-approval-after-read");
    let approval = tokio::spawn({
        let router = h.router.clone();
        let id = config_id(a.as_bytes());
        async move { approve(&router, &id).await }
    });
    reached.await.unwrap();
    push_config(&h.github, &h.settings, &b);
    pass(&h.new_ops()).await;
    approve(&h.router, &config_id(b.as_bytes())).await.ok();
    release.send(()).unwrap();
    approval.await.unwrap().error(409, "stale_config");
    assert_eq!(current(&h).content, b);
    assert_eq!(configs(&h.router).await["current"], view(&b));
}

/// A pass whose read of the file at A's commit is slow while another
/// reconciler publishes B never puts A back: B stays pending and A is
/// refused `stale_config`.
#[tokio::test]
async fn a_slow_pass_never_puts_back_a_superseded_config() {
    let h = Harness::new();
    let a = changed("stagings: 3", "stagings: 2");
    let b = changed("stagings: 3", "stagings: 1");
    push_config(&h.github, &h.settings, &a);
    pass(&h.ops).await;
    let release = h.github.gates.hold("file", CONTROL_REPO);
    let slow = tokio::spawn({
        let ops = Arc::new(h.new_ops());
        async move { pass(&ops).await }
    });
    h.github.gates.entered.notified().await;
    push_config(&h.github, &h.settings, &b);
    pass(&h.new_ops()).await;
    release.send(()).unwrap();
    slow.await.unwrap();
    let id_b = config_id(b.as_bytes());
    assert_eq!(configs(&h.router).await["pending"]["id"], id_b.as_str());
    let id_a = config_id(a.as_bytes());
    approve(&h.router, &id_a).await.error(409, "stale_config");
    assert_eq!(approve(&h.router, &id_b).await.ok()["id"], id_b.as_str());
}

/// With A superseded by B, a slow read of the head briefly back at A is
/// fenced by a newer pass that sees B again and changes nothing: B stays
/// pending and A stays stale.
#[tokio::test]
async fn a_newer_pass_that_changes_nothing_still_fences_a_slow_one() {
    let h = Harness::new();
    let a = changed("stagings: 3", "stagings: 2");
    let b = changed("stagings: 3", "stagings: 1");
    push_config(&h.github, &h.settings, &a);
    pass(&h.ops).await;
    push_config(&h.github, &h.settings, &b);
    pass(&h.ops).await;
    push_config(&h.github, &h.settings, &a);
    let release = h.github.gates.hold("file", CONTROL_REPO);
    let slow = tokio::spawn({
        let ops = Arc::new(h.new_ops());
        async move { pass(&ops).await }
    });
    h.github.gates.entered.notified().await;
    push_config(&h.github, &h.settings, &b);
    pass(&h.new_ops()).await;
    release.send(()).unwrap();
    slow.await.unwrap();
    let id_b = config_id(b.as_bytes());
    assert_eq!(configs(&h.router).await["pending"]["id"], id_b.as_str());
    let id_a = config_id(a.as_bytes());
    approve(&h.router, &id_a).await.error(409, "stale_config");
    assert_eq!(approve(&h.router, &id_b).await.ok()["id"], id_b.as_str());
}

/// A malformed file is pending under the first 16 hex digits of the SHA-256
/// of its bytes, with the schema's diagnostic in the view and in the
/// approval's refusal (`config_problems`); the current config stays in
/// effect. A failed read of the control repository changes nothing pending.
#[tokio::test]
async fn a_malformed_config_is_pending_with_its_diagnostic_and_refused() {
    let h = Harness::new();
    let malformed = changed("stagings: 3", "stagings: lots");
    push_config(&h.github, &h.settings, &malformed);
    pass(&h.ops).await;
    let digest = sha2::Sha256::digest(malformed.as_bytes());
    let id = digest.iter().fold(String::new(), |mut id, b| {
        write!(id, "{b:02x}").unwrap();
        id
    });
    let id = &id[..16];
    let pending = configs(&h.router).await["pending"].clone();
    assert_eq!(pending["id"], id);
    let problems = pending["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    let problem = problems[0].as_str().unwrap();
    assert!(
        problem.contains("limits.stagings") && problem.contains("invalid"),
        "{problem}"
    );
    let message = approve(&h.router, id).await.error(422, "config_problems");
    assert!(message.contains(problem), "{message}");
    assert_eq!(current(&h).content, text(CONFIG));
    create(&h.router, &TOKEN, "demo", json!({})).await.ok();

    let record = h.store.dump()[control::CURRENT].clone();
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    push_config(
        &h.github,
        &h.settings,
        &changed("stagings: 3", "stagings: 1"),
    );
    pass(&h.ops).await;
    assert_eq!(h.store.dump()[control::CURRENT], record);
    assert_eq!(configs(&h.router).await["pending"], pending);
}

/// An approved config applies from the next call of the same Ops and
/// router: a lowered `limits.stagings` binds the next create, a new service
/// is named by an override, and an account removed from `allow` is refused
/// on its next call and at the token exchange.
#[tokio::test]
async fn an_approved_config_applies_from_the_next_call_without_a_restart() {
    let h = Harness::new();
    for branch in ["main", "feature"] {
        h.github
            .set_branch("demo/api", branch, &sha(&format!("api-{branch}")));
    }
    let over = json!({"api": "feature"});
    create(&h.router, &TOKEN, "one", over.clone())
        .await
        .error(400, "unknown_service");
    let next = text(CONFIG)
        .replace("stagings: 3", "stagings: 1")
        .replace("demo/site]", "demo/site, demo/api]")
        .replace(
            "limits:",
            "  api: {repo: demo/api, build: {dockerfile: Dockerfile}}\nlimits:",
        );
    push_config(&h.github, &h.settings, &next);
    pass(&h.ops).await;
    approve(&h.router, &config_id(next.as_bytes())).await.ok();
    create(&h.router, &TOKEN, "one", over).await.ok();
    create(&h.router, &TOKEN, "two", json!({}))
        .await
        .error(409, "staging_limit");

    let (status, _) = browser::post_token(&h.router, &exchange(GITHUB_USERS[0].0)).await;
    assert_eq!(status, 200);
    let removed = next.replace("allow: [demo-agent, second-agent]", "allow: [second-agent]");
    push_config(&h.github, &h.settings, &removed);
    pass(&h.ops).await;
    approve(&h.router, &config_id(removed.as_bytes()))
        .await
        .ok();
    rest(&h.router, &TOKEN, "GET", "/v1/stagings", Value::Null)
        .await
        .error(401, "unauthorized");
    assert_eq!(mcp_status(&h.router, &TOKEN, "list_stagings").await, 401);
    let (status, body) = browser::post_token(&h.router, &exchange(GITHUB_USERS[0].0)).await;
    assert_eq!(
        (status, &body["error"]),
        (400, &json!("invalid_request")),
        "{body}"
    );
}

/// An approval while the background loop sleeps its interval of no config
/// (5m) wakes it: the next interval is the approved config's (30s), so a
/// change of the head is pending once that interval passes, with no manual
/// pass.
#[tokio::test]
async fn an_approval_wakes_the_background_loop_onto_the_approved_interval() {
    let h = Harness::fresh(CONFIG);
    let _background = h.serve_background();
    h.clock.until_sleeping(1).await;
    let id = config_id(text(CONFIG).as_bytes());
    assert_eq!(configs(&h.router).await["pending"]["id"], id.as_str());
    approve(&h.router, &id).await.ok();
    let next = changed("stagings: 3", "stagings: 1");
    push_config(&h.github, &h.settings, &next);
    // the woken loop sleeps again, on the approved interval
    let interval = Duration::from_secs(common::INTERVAL);
    h.clock.until_sleeping_within(interval).await;
    assert_eq!(configs(&h.router).await["pending"], Value::Null);
    h.advance(common::INTERVAL);
    h.clock.until_sleeping(1).await;
    let pending = config_id(next.as_bytes());
    assert_eq!(configs(&h.router).await["pending"]["id"], pending.as_str());
}

/// With the control repository unreadable (GitHub down), a staging past its
/// expiry still gets its teardown from its bundle and ends destroyed, and
/// `config/current` stays in effect.
#[tokio::test]
async fn expiry_tears_down_from_the_bundle_while_the_control_repository_is_unreadable() {
    let h = Harness::new();
    let _expiry = h.serve_background();
    h.advance(5);
    let expires = h.now().as_secs() + TTL;
    h.ready("demo", json!({})).await;
    let before = (current(&h), configs(&h.router).await);
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    *h.github.fetch_fails.lock().unwrap() = Some("connection refused".into());

    ticks_until(&h, expires, "demo", 1).await;
    h.run("demo", 2).await;
    let result = block(h.wait("demo", 2, 0).await.unwrap());
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(h.docker.labelled("demo", "test"), [] as [String; 0]);
    assert_eq!((current(&h), configs(&h.router).await), before);
    h.list().await.unwrap();
}

/// An execution that read config A before B was approved runs to its end on
/// A (its `IaC` environment) and is `ready`; the next one runs on B. After B
/// is approved, stagings created under A are destroyed from their bundles,
/// one on request and one by a reconciler pass past its TTL.
#[tokio::test]
async fn an_execution_runs_on_the_config_it_read_and_bundles_destroy_after_a_change() {
    let env = tagged;
    let h = Harness::with_config("test", Arc::default(), &env("a"));
    h.ready("old", json!({})).await;
    create(&h.router, &TOKEN, "demo", json!({})).await.ok();
    let (reached, release) = h.faults.hold("after-lease");
    let (_, run) = h.spawn_run("demo", 1);
    reached.await.unwrap();
    let b = env("b");
    push_config(&h.github, &h.settings, &b);
    pass(&h.ops).await;
    approve(&h.router, &config_id(b.as_bytes())).await.ok();
    release.send(()).unwrap();
    let result = run.await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let applies = h.iac.applies.lock().unwrap().clone();
    assert_eq!(
        applies.iter().map(|a| tag(&a.request)).collect::<Vec<_>>(),
        ["a", "a"]
    );

    h.ready("new", json!({})).await;
    assert_eq!(tag(&h.iac.applies.lock().unwrap()[2].request), "b");

    let destroyed = h.destroyed("demo").await;
    assert_eq!(destroyed.status, Status::Destroyed, "{:?}", destroyed.error);
    h.advance(TTL + 1);
    pass(&h.ops).await;
    let seq = h.seq("old").await;
    h.run("old", seq).await;
    let old = block(h.wait("old", seq, 0).await.unwrap());
    assert_eq!(old.status, Status::Destroyed, "{:?}", old.error);
    // both from the bundles their applies under A wrote
    let destroys = h.iac.destroys.lock().unwrap().clone();
    let tags: Vec<_> = destroys.iter().map(|d| tag(&d.request)).collect();
    assert_eq!(tags, ["a", "a"]);
    assert_eq!(h.docker.labelled("demo", "test"), [] as [String; 0]);
    assert_eq!(h.docker.labelled("old", "test"), [] as [String; 0]);
}

/// An execution that died under A before any step is replaced, once B is
/// approved, by one that reads B at its start: its apply has B's `IaC`
/// environment, with the pins and sources the seq was admitted with.
#[tokio::test]
async fn a_replacement_execution_runs_on_the_config_current_at_its_start() {
    let h = Harness::with_config("test", Arc::default(), &tagged("a"));
    create(&h.router, &TOKEN, "demo", json!({})).await.ok();
    h.crash_at("after-lease", "demo", 1).await;
    let b = tagged("b");
    push_config(&h.github, &h.settings, &b);
    pass(&h.ops).await;
    approve(&h.router, &config_id(b.as_bytes())).await.ok();
    // the pass launches the dead execution's replacement
    pass(&h.ops).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let applies = h.iac.applies.lock().unwrap().clone();
    assert_eq!(
        applies.iter().map(|a| tag(&a.request)).collect::<Vec<_>>(),
        ["b"]
    );
}

/// The test config with `TF_VAR_tag: <tag>` in its `IaC` environment.
fn tagged(tag: &str) -> String {
    text(CONFIG).replace(
        "TF_VAR_host: localhost}",
        &format!("TF_VAR_host: localhost, TF_VAR_tag: {tag}}}"),
    )
}

fn tag(request: &sandcastle_core::providers::ApplyRequest) -> String {
    request.env["TF_VAR_tag"].clone()
}

/// An execution held on config A hands off to a newer seq admitted under
/// B, which names a service only B has; C, without that service, is
/// approved before the handoff: the seq keeps B's services, which its
/// pins were resolved against, builds the new service and is `ready`,
/// while its apply keeps A's `IaC` environment, which the execution read at
/// its start.
#[tokio::test]
async fn a_newer_seq_keeps_the_sources_it_was_admitted_under() {
    let h = Harness::with_config("test", Arc::default(), &tagged("a"));
    h.github.set_branch("demo/api", "main", &sha("api-main"));
    create(&h.router, &TOKEN, "demo", json!({})).await.ok();
    let (reached, release) = h.faults.hold("after-lease");
    let (_, run) = h.spawn_run("demo", 1);
    reached.await.unwrap();
    let b = tagged("b")
        .replace("demo/site]", "demo/site, demo/api]")
        .replace(
            "limits:",
            "  api: {repo: demo/api, build: {dockerfile: Dockerfile}}\nlimits:",
        );
    push_config(&h.github, &h.settings, &b);
    pass(&h.ops).await;
    approve(&h.router, &config_id(b.as_bytes())).await.ok();
    let update = create(&h.router, &TOKEN, "demo", json!({"api": "main"})).await;
    assert_eq!(update.ok()["seq"], 2);
    let c = tagged("c").replace("stagings: 3", "stagings: 2");
    push_config(&h.github, &h.settings, &c);
    pass(&h.ops).await;
    approve(&h.router, &config_id(c.as_bytes())).await.ok();
    release.send(()).unwrap();
    let result = run.await.unwrap().unwrap();
    assert_eq!(
        (result.seq, result.status),
        (2, Status::Ready),
        "{:?}",
        result.error
    );
    let context = |b: &common::Built| b.request.context.file_name().unwrap().to_owned();
    let built: Vec<_> = h
        .builder
        .builds
        .lock()
        .unwrap()
        .iter()
        .map(context)
        .collect();
    assert!(
        built
            .iter()
            .any(|c| c.to_string_lossy().starts_with("api-")),
        "{built:?}"
    );
    let applies = h.iac.applies.lock().unwrap().clone();
    assert_eq!(
        applies.iter().map(|a| tag(&a.request)).collect::<Vec<_>>(),
        ["a"]
    );
}

/// A control read GitHub never answers fails at its deadline on the clock:
/// the rest of the pass queues the expired staging's teardown, which runs
/// from its bundle, and `config/current` stays in effect.
#[tokio::test]
async fn an_unanswered_control_read_fails_at_its_deadline_and_expiry_goes_on() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    let before = current(&h);
    h.advance(TTL + 1);
    let _held = h.github.gates.hold("file", CONTROL_REPO);
    let pass = tokio::spawn({
        let ops = h.ops.clone();
        async move { pass(&ops).await }
    });
    h.github.gates.entered.notified().await;
    h.clock.until_sleeping(1).await;
    h.advance(control::READ_DEADLINE.as_secs());
    pass.await.unwrap();
    assert_eq!(h.seq("demo").await, 2);
    h.run("demo", 2).await;
    let result = block(h.wait("demo", 2, 0).await.unwrap());
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(h.docker.labelled("demo", "test"), [] as [String; 0]);
    assert_eq!(current(&h), before);
}

/// A new Ops over the same Store runs on `config/current` while the head
/// holds another config: its `allow` and `limits.stagings` are current's.
#[tokio::test]
async fn a_new_process_runs_on_the_current_config_not_the_head() {
    let h = Harness::new();
    let head = changed("stagings: 3", "stagings: 1")
        .replace("allow: [demo-agent, second-agent]", "allow: [second-agent]");
    push_config(&h.github, &h.settings, &head);
    let ops = Arc::new(h.new_ops());
    pass(&ops).await;
    let router = sandcastle_server::router(ops, KEY, None, None);
    create(&router, &TOKEN, "one", json!({})).await.ok();
    create(&router, &TOKEN, "two", json!({})).await.ok();
    let seen = configs(&router).await;
    assert_eq!(seen["current"], view(&text(CONFIG)));
    assert_eq!(seen["pending"]["id"], config_id(head.as_bytes()).as_str());
}

/// MCP offers neither the config's view nor its approval: no tool names a
/// config.
#[tokio::test]
async fn mcp_has_no_config_tool() {
    let h = Harness::new();
    let (status, body) = h.send(mcp(Some(&TOKEN), "tools/list", json!({}))).await;
    assert_eq!(status, 200, "{body}");
    let listed = common::rpc_result(&body);
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_ne!(names, [] as [&str; 0]);
    assert!(names.iter().all(|n| !n.contains("config")), "{names:?}");
}

/// The config's `iac` is checked offline: a binary other than `tofu` or
/// `terraform`, or a version not of a release's form, is a problem of the
/// pending config that its approval is refused for; the accepted forms
/// approve.
#[tokio::test]
async fn an_iac_of_another_binary_or_no_releases_version_is_a_pending_problem() {
    let h = Harness::new();
    let iac = |iac: &str| changed("stack: {repo", &format!("iac: {iac}\nstack: {{repo"));
    for (bad, problem) in [
        (
            "{binary: kubectl, version: 1.12.0}",
            "iac.binary: \"kubectl\"",
        ),
        ("{binary: tofu, version: latest}", "iac.version: \"latest\""),
        (
            "{binary: tofu, version: v1.12.0}",
            "iac.version: \"v1.12.0\"",
        ),
        ("{binary: tofu, version: 1.12}", "iac.version: \"1.12\""),
    ] {
        let text = iac(bad);
        push_config(&h.github, &h.settings, &text);
        pass(&h.ops).await;
        let pending = configs(&h.router).await["pending"].clone();
        let problems = pending["problems"].as_array().unwrap();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].as_str().unwrap().starts_with(problem),
            "{problems:?}"
        );
        let id = config_id(text.as_bytes());
        let message = approve(&h.router, &id).await.error(422, "config_problems");
        assert!(message.contains(problem), "{message}");
    }
    for good in [
        "{binary: tofu, version: 1.12.0}",
        "{binary: tofu, version: 1.10.0-rc1}",
        "{binary: terraform, version: 1.14.3}",
    ] {
        let text = iac(good);
        push_config(&h.github, &h.settings, &text);
        pass(&h.ops).await;
        assert_eq!(configs(&h.router).await["pending"]["problems"], json!([]));
        approve(&h.router, &config_id(text.as_bytes())).await.ok();
    }
}

/// A config naming another `tofu` version, approved over REST, binds the
/// next execution of the same `serve` and Converge with no restart: it
/// downloads that version.
#[tokio::test]
async fn an_approved_iac_applies_to_the_next_execution_without_a_restart() {
    let h = Harness::new();
    h.ready("before", json!({})).await;
    let source = h.settings.iac_releases.clone();
    let url = h
        .releases
        .publish(&source, "1.12.0", &common::exe("1.12.0", "release"), None);
    let text = changed(
        "stack: {repo",
        "iac: {binary: tofu, version: 1.12.0}\nstack: {repo",
    );
    push_config(&h.github, &h.settings, &text);
    pass(&h.ops).await;
    approve(&h.router, &config_id(text.as_bytes())).await.ok();
    create(&h.router, &TOKEN, "after", json!({})).await.ok();
    let result = h.run("after", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let logs = h.logs("after", 1).await.unwrap();
    let downloaded: Vec<_> = logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == "iac_downloaded")
        .collect();
    assert_eq!(downloaded.len(), 1, "{logs}");
    assert_eq!(
        (&downloaded[0]["version"], &downloaded[0]["url"]),
        (&json!("1.12.0"), &json!(url))
    );
    let logs = h.logs("before", 1).await.unwrap();
    assert!(!logs.to_string().contains("iac_downloaded"));
}
