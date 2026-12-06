//! REST under `/v1` on the real router and core (PRD §6.2): each call
//! answers what its MCP tool answers for the same staging, links absolute;
//! stagings move between the surfaces; `Idempotency-Key` is MCP's request id;
//! every refusal is a JSON code under its documented status; the bearer
//! check comes first.

use crate::common;

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, HeaderValue, Request},
};
use common::{
    APPROVER, BASE, CONFIG, GITHUB_USERS, Harness, KEY, TOKEN, block, browser, sha, token_for,
};
use http_body_util::BodyExt;
use sandcastle_core::{
    ops::Sender,
    staging::{ResultBlock, Status},
};
use serde_json::{Value, json};
use tower::ServiceExt;

const CHALLENGE: &str = r#"Bearer resource_metadata="http://sandcastle.test:8080/.well-known/oauth-protected-resource""#;

/// An answer of the router: status, headers and the body as text.
#[derive(Debug)]
struct Reply {
    status: u16,
    headers: HeaderMap,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {self:?}"))
    }

    /// Asserts the JSON error `code` under `status`; its message.
    fn error(&self, status: u16, code: &str) -> String {
        assert_eq!(self.status, status, "{self:?}");
        let json = self
            .headers
            .get("content-type")
            .map(|v| v.to_str().unwrap());
        assert_eq!(json, Some("application/json"), "{self:?}");
        let body = self.json();
        assert_eq!(body["code"], code, "{self:?}");
        assert_eq!(body.as_object().unwrap().len(), 2, "{self:?}");
        let message = body["message"].as_str().unwrap();
        assert_ne!(message, "");
        message.to_owned()
    }
}

/// A request to `router` with the bearer `token` and the extra `headers`.
async fn send_as(
    router: &Router,
    token: Option<&str>,
    method: &str,
    path: &str,
    headers: &[(&str, HeaderValue)],
    body: &str,
) -> Reply {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    for (name, value) in headers {
        request = request.header(*name, value.clone());
    }
    let request = request.body(Body::from(body.to_owned())).unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    Reply {
        status,
        headers,
        body: String::from_utf8(body.to_vec()).unwrap(),
    }
}

/// A REST call of demo-agent on the harness's router.
async fn rest(h: &Harness, method: &str, path: &str, body: &str) -> Reply {
    send_as(&h.router, Some(&TOKEN), method, path, &[], body).await
}

/// The same with `Idempotency-Key: key`.
async fn keyed(h: &Harness, key: &[u8], method: &str, path: &str, body: &str) -> Reply {
    let key = HeaderValue::from_bytes(key).unwrap();
    send_as(
        &h.router,
        Some(&TOKEN),
        method,
        path,
        &[("idempotency-key", key)],
        body,
    )
    .await
}

/// A REST answer that succeeded: its JSON.
fn ok(reply: &Reply) -> Value {
    assert_eq!(reply.status, 200, "{reply:?}");
    reply.json()
}

async fn create(h: &Harness, name: &str, overrides: Value) -> Value {
    let body = json!({"name": name, "overrides": overrides}).to_string();
    ok(&rest(h, "POST", "/v1/stagings", &body).await)
}

async fn get(h: &Harness, name: &str) -> Value {
    ok(&rest(h, "GET", &format!("/v1/stagings/{name}"), "").await)
}

async fn destroy(h: &Harness, name: &str) -> Value {
    ok(&rest(h, "DELETE", &format!("/v1/stagings/{name}"), "").await)
}

async fn wait(h: &Harness, name: &str, seq: u64, timeout: u64) -> Value {
    let path = format!("/v1/stagings/{name}/wait?seq={seq}&timeout_seconds={timeout}");
    ok(&rest(h, "GET", &path, "").await)
}

async fn logs(h: &Harness, name: &str, seq: u64) -> Value {
    ok(&rest(h, "GET", &format!("/v1/stagings/{name}/logs?seq={seq}"), "").await)
}

async fn list(h: &Harness) -> Value {
    ok(&rest(h, "GET", "/v1/stagings", "").await)
}

/// Runs the latest execution of `name`, moving the clock whenever it sleeps.
async fn run_ticking(h: &Harness, name: &str, seq: u64) -> ResultBlock {
    let converge = h.converge();
    Box::pin(h.driven(converge.run(name, seq))).await.unwrap()
}

/// Every link of a JSON answer (`link` and `links` fields, at any depth).
fn links(value: &Value) -> Vec<String> {
    match value {
        Value::Object(map) => map
            .iter()
            .flat_map(|(key, v)| match (key.as_str(), v) {
                ("link", Value::String(link)) => vec![link.clone()],
                ("links", Value::Array(all)) => {
                    all.iter().map(|l| l.as_str().unwrap().to_owned()).collect()
                }
                _ => links(v),
            })
            .collect(),
        Value::Array(all) => all.iter().flat_map(links).collect(),
        _ => vec![],
    }
}

/// Asserts each link is absolute under the instance URL and opens.
async fn opens(h: &Harness, value: &Value) {
    let all = links(value);
    assert!(!all.is_empty(), "{value}");
    for link in all {
        assert!(link.starts_with(&format!("{BASE}/logs/")), "{link}");
        assert_eq!(h.open(&link).await.0, 200, "{link}");
    }
}

#[tokio::test]
async fn each_rest_call_answers_what_its_mcp_tool_answers() {
    let h = Harness::new();
    let handle = create(&h, "demo", json!({"web": "feature"})).await;
    assert_eq!(handle["name"], "demo");
    assert_eq!(handle["seq"], 1);
    let id = handle["request_id"].as_str().unwrap().to_owned();
    assert_eq!(h.receipt(&id)["surface"], "api");
    assert_eq!(h.receipt(&id)["actor"], "demo-agent");
    h.run("demo", 1).await;

    let waited = wait(&h, "demo", 1, 900).await;
    assert_eq!(block(waited.clone()).status, Status::Ready);
    assert_eq!(Ok(waited.clone()), h.wait("demo", 1, 900).await);
    opens(&h, &waited).await;
    let read = get(&h, "demo").await;
    assert_eq!(read, waited);
    assert_eq!(Ok(read), h.get("demo").await);
    let events = logs(&h, "demo", 1).await;
    assert_eq!(Ok(events.clone()), h.logs("demo", 1).await);
    assert!(events["events"].as_array().unwrap().len() > 2);
    opens(&h, &events).await;
    let live = list(&h).await;
    assert_eq!(Ok(live.clone()), h.list().await);
    assert_eq!(live["stagings"][0]["name"], "demo");
    assert_eq!(live["stagings"][0]["status"], "ready");

    let down = destroy(&h, "demo").await;
    assert_eq!(down["seq"], 2);
    let id = down["request_id"].as_str().unwrap();
    assert_eq!(h.receipt(id)["surface"], "api");
    assert_eq!(h.receipt(id)["command"]["op"], "down");
    h.run("demo", 2).await;
    let gone = wait(&h, "demo", 2, 900).await;
    assert_eq!(block(gone.clone()).status, Status::Destroyed);
    assert_eq!(Ok(gone), h.wait("demo", 2, 900).await);
    assert_eq!(list(&h).await, json!({"stagings": []}));
    assert_eq!(Ok(logs(&h, "demo", 2).await), h.logs("demo", 2).await);
}

#[tokio::test]
async fn a_wait_at_its_timeout_answers_the_current_block_on_the_moved_clock() {
    let h = Harness::new();
    create(&h, "demo", json!({})).await;
    let start = h.now();
    let waiting = wait(&h, "demo", 1, 3);
    let tick = async {
        for _ in 0..3 {
            h.clock.until_sleeping(1).await;
            h.advance(1);
        }
    };
    let (result, ()) = tokio::join!(waiting, tick);
    assert_eq!(block(result.clone()).status, Status::Converging);
    assert_eq!(
        h.now().checked_sub(start).unwrap(),
        std::time::Duration::from_secs(3)
    );
    assert_eq!(Ok(result), h.get("demo").await);
}

#[tokio::test]
async fn the_logs_of_a_failed_run_show_its_excerpt_and_absolute_link_as_mcp_does() {
    let h = Harness::new();
    let output = "#1 step\nERROR: failed to solve: exit 1";
    *h.builder.fail.lock().unwrap() = Some(output.into());
    create(&h, "demo", json!({})).await;
    Box::pin(run_ticking(&h, "demo", 1)).await;
    let events = logs(&h, "demo", 1).await;
    assert_eq!(Ok(events.clone()), h.logs("demo", 1).await);
    let failed = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["event"] == "failed")
        .unwrap_or_else(|| panic!("{events}"));
    assert_eq!(failed["step"], "build", "{failed}");
    assert!(failed["excerpt"].as_str().unwrap().ends_with("exit 1"));
    let link = failed["links"][0].as_str().unwrap();
    assert!(link.starts_with(&format!("{BASE}/logs/demo/1/")), "{link}");
    assert_eq!(h.open(link).await.2, output);
    let result = wait(&h, "demo", 1, 0).await;
    assert_eq!(result["error"]["links"][0], link);
    assert_eq!(Ok(result), h.wait("demo", 1, 0).await);
}

#[tokio::test]
async fn a_staging_moves_between_rest_and_mcp_both_ways() {
    let h = Harness::new();
    // made over REST, used over MCP
    create(&h, "rest-made", json!({})).await;
    h.run("rest-made", 1).await;
    assert_eq!(
        block(h.get("rest-made").await.unwrap()).status,
        Status::Ready
    );
    assert_eq!(
        block(h.wait("rest-made", 1, 0).await.unwrap()).status,
        Status::Ready
    );
    assert_eq!(h.list().await.unwrap()["stagings"][0]["name"], "rest-made");
    let down = h.destroy("rest-made").await.unwrap();
    assert_eq!(down["seq"], 2);
    h.run("rest-made", 2).await;
    assert_eq!(
        block(h.wait("rest-made", 2, 0).await.unwrap()).status,
        Status::Destroyed
    );

    // made over MCP, used over REST
    h.create("mcp-made", json!({})).await.unwrap();
    h.run("mcp-made", 1).await;
    assert_eq!(block(get(&h, "mcp-made").await).status, Status::Ready);
    assert_eq!(
        block(wait(&h, "mcp-made", 1, 0).await).status,
        Status::Ready
    );
    assert_eq!(list(&h).await["stagings"][0]["name"], "mcp-made");
    let down = destroy(&h, "mcp-made").await;
    assert_eq!(down["seq"], 2);
    h.run("mcp-made", 2).await;
    assert_eq!(
        block(wait(&h, "mcp-made", 2, 0).await).status,
        Status::Destroyed
    );
    assert_eq!(list(&h).await, json!({"stagings": []}));
}

#[tokio::test]
async fn an_idempotency_key_replays_its_first_answer_and_is_one_namespace_with_mcp() {
    let h = Harness::new();
    let body = json!({"name": "demo"}).to_string();
    let first = ok(&keyed(&h, b"key-1", "POST", "/v1/stagings", &body).await);
    assert_eq!(
        first,
        json!({"name": "demo", "seq": 1, "request_id": "key-1"})
    );
    assert_eq!(h.receipt("key-1")["surface"], "api");
    let again = ok(&keyed(&h, b"key-1", "POST", "/v1/stagings", &body).await);
    assert_eq!(again, first);
    assert_eq!(h.seq("demo").await, 1);
    assert_eq!(h.executor.starts().len(), 1);

    // the same key with another command, over REST or as MCP's request_id
    let before = h.store.dump();
    let other = json!({"name": "other"}).to_string();
    keyed(&h, b"key-1", "POST", "/v1/stagings", &other)
        .await
        .error(422, "request_id_reused");
    keyed(&h, b"key-1", "DELETE", "/v1/stagings/demo", "")
        .await
        .error(422, "request_id_reused");
    let mcp = h.destroy_with("key-1", "demo").await.unwrap_err();
    assert!(mcp.starts_with("request_id_reused: "), "{mcp}");
    assert_eq!(h.store.dump(), before);
    // and an MCP request id is a REST key
    h.create_with("mcp-key", "other", json!({})).await.unwrap();
    keyed(&h, b"mcp-key", "DELETE", "/v1/stagings/other", "")
        .await
        .error(422, "request_id_reused");

    // a recorded not_found stays the answer of its key
    let refused = keyed(&h, b"key-2", "DELETE", "/v1/stagings/ghost", "").await;
    let message = refused.error(404, "not_found");
    h.create("ghost", json!({})).await.unwrap();
    let again = keyed(&h, b"key-2", "DELETE", "/v1/stagings/ghost", "").await;
    assert_eq!(again.error(404, "not_found"), message);
    let mcp = h.destroy_with("key-2", "ghost").await.unwrap_err();
    assert_eq!(mcp, format!("not_found: {message}"));
    let ghost = block(h.get("ghost").await.unwrap());
    assert_eq!((ghost.seq, ghost.status), (1, Status::Converging));
    assert_eq!(h.receipt("key-2")["surface"], "api");
}

#[tokio::test]
async fn a_malformed_idempotency_key_is_refused_and_writes_nothing() {
    let h = Harness::new();
    let body = json!({"name": "demo"}).to_string();
    let before = h.store.dump();
    for key in [
        &b"has space"[..],
        b"-leading-dash",
        b"",
        &[b'k'; 129],
        b"caf\xc3\xa9",
        b"\xff\xfe",
    ] {
        keyed(&h, key, "POST", "/v1/stagings", &body)
            .await
            .error(400, "invalid_request_id");
        keyed(&h, key, "DELETE", "/v1/stagings/demo", "")
            .await
            .error(400, "invalid_request_id");
    }
    let twice = [
        ("idempotency-key", HeaderValue::from_static("a")),
        ("idempotency-key", HeaderValue::from_static("a")),
    ];
    send_as(
        &h.router,
        Some(&TOKEN),
        "POST",
        "/v1/stagings",
        &twice,
        &body,
    )
    .await
    .error(400, "invalid_request_id");
    assert_eq!(h.store.dump(), before);
    assert_eq!(h.executor.starts(), [] as [(std::string::String, u64); 0]);
}

/// The refusals of a create by its name, overrides or body.
async fn refused_creates(h: &Harness) {
    for (name, overrides, status, code) in [
        ("Bad_Name", json!({}), 400, "invalid_name"),
        ("x", json!({}), 400, "invalid_name"),
        ("demo", json!({"nope": "main"}), 400, "unknown_service"),
        (
            "demo",
            json!({"hello": "no-such-branch"}),
            422,
            "unresolved_ref",
        ),
        (
            "demo",
            json!({"hello": sha("never-pushed")}),
            422,
            "unresolved_ref",
        ),
    ] {
        let body = json!({"name": name, "overrides": overrides}).to_string();
        rest(h, "POST", "/v1/stagings", &body)
            .await
            .error(status, code);
    }
    let before = h.store.dump();
    for body in [
        "{",
        "",
        "[]",
        r#"["demo", {}]"#,
        r#"["demo"]"#,
        r#""demo""#,
        r#"{"overrides": {}}"#,
        r#"{"name": 7}"#,
        r#"{"name": "demo", "overrides": ["hello"]}"#,
        r#"{"name": "demo", "request_id": "r-1"}"#,
    ] {
        rest(h, "POST", "/v1/stagings", body)
            .await
            .error(400, "invalid_body");
    }
    assert_eq!(h.store.dump(), before);
    rest(h, "GET", "/v1/stagings/nope", "")
        .await
        .error(404, "not_found");
}

/// The refusals of a request by its query, path or timeout, which change no
/// time.
async fn refused_requests(h: &Harness) {
    let start = h.now();
    for path in [
        "/v1/stagings/demo/wait",
        "/v1/stagings/demo/wait?seq=one",
        "/v1/stagings/demo/wait?seq=1&timeout_seconds=-1",
        "/v1/stagings/demo/wait?seq=1&timeout=5",
        "/v1/stagings/demo/logs",
        "/v1/stagings/demo/logs?seq=1&seq=2",
    ] {
        rest(h, "GET", path, "").await.error(400, "invalid_query");
    }
    for path in [
        "/v1/stagings/%FF",
        "/v1/stagings/%FF/wait?seq=1",
        "/v1/stagings/%C3/logs?seq=1",
        "/v1/stagings/demo%2G",
        "/v1/stagings/a%20b/wait?seq=1",
        "/v1/stagings/.demo/logs?seq=1",
        "/v1/stagings/a%2Fb",
    ] {
        rest(h, "GET", path, "").await.error(400, "invalid_path");
    }
    rest(h, "DELETE", "/v1/stagings/%FF", "")
        .await
        .error(400, "invalid_path");
    rest(
        h,
        "GET",
        "/v1/stagings/demo/wait?seq=1&timeout_seconds=901",
        "",
    )
    .await
    .error(400, "invalid_timeout");
    rest(h, "GET", "/v1/stagings/demo/wait?seq=2", "")
        .await
        .error(404, "not_found");
    rest(h, "GET", "/v1/stagings/demo/logs?seq=2", "")
        .await
        .error(404, "not_found");
    assert_eq!(h.now(), start);
    for path in [
        "/v1/nope",
        "/v1",
        "/v1/",
        "/v1/stagings/demo/other",
        "/v1/health/x",
    ] {
        rest(h, "GET", path, "").await.error(404, "unknown_route");
    }
}

#[tokio::test]
async fn every_refusal_is_a_json_code_under_its_documented_status() {
    let h = Harness::new();
    let post = |body: Value| body.to_string();
    refused_creates(&h).await;
    create(&h, "demo", json!({})).await;
    refused_requests(&h).await;
    for (method, path) in [
        ("PATCH", "/v1/stagings/demo"),
        ("PUT", "/v1/stagings"),
        ("POST", "/v1/stagings/demo/wait"),
        ("DELETE", "/v1/stagings"),
        ("PATCH", "/v1/health"),
        ("POST", "/v1/health"),
    ] {
        rest(&h, method, path, r#"{"name": "demo"}"#)
            .await
            .error(405, "method_not_allowed");
    }
    // the staging limit: demo and two more are live
    create(&h, "two", json!({})).await;
    create(&h, "three", json!({})).await;
    rest(&h, "POST", "/v1/stagings", &post(json!({"name": "four"})))
        .await
        .error(409, "staging_limit");
    // GitHub does not answer
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    rest(&h, "POST", "/v1/stagings", &post(json!({"name": "two"})))
        .await
        .error(502, "github");
    // the Store fails a read
    drop(h.store.hold_list(|_| true));
    rest(&h, "GET", "/v1/stagings", "")
        .await
        .error(500, "internal");
}

#[tokio::test]
async fn a_wait_on_a_superseded_seq_answers_at_once() {
    let h = Harness::new();
    create(&h, "demo", json!({})).await;
    create(&h, "demo", json!({"web": "feature"})).await;
    let start = h.now();
    let result = wait(&h, "demo", 1, 900).await;
    assert_eq!(result["status"], "superseded");
    assert_eq!(result["superseded_by"], 2);
    assert_eq!(Ok(result), h.wait("demo", 1, 900).await);
    assert_eq!(h.now(), start);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retry_meeting_an_admission_in_progress_is_told_to_come_back() {
    let h = Harness::new();
    // another serve, alive, holds the admission of key-1
    let other = std::sync::Arc::new(h.new_ops());
    let resolve = h.gates.hold("resolve", "demo/hello");
    let first = tokio::spawn({
        let other = other.clone();
        async move {
            let sender = Sender {
                actor: "demo-agent",
                surface: "api",
                request_id: Some("key-1"),
                basis: None,
            };
            other
                .create(&sender, "demo", &std::collections::BTreeMap::default())
                .await
                .map(|handle| handle.seq)
        }
    });
    h.gates.entered.notified().await;
    let body = json!({"name": "demo"}).to_string();
    keyed(&h, b"key-1", "POST", "/v1/stagings", &body)
        .await
        .error(409, "admission_in_progress");
    drop(resolve);
    assert_eq!(first.await.unwrap(), Ok(1));
    let again = ok(&keyed(&h, b"key-1", "POST", "/v1/stagings", &body).await);
    assert_eq!(again["seq"], 1);
}

/// Every route under /v1 but health, a known method on it and one it lacks,
/// an unknown path.
const GUARDED: [(&str, &str); 11] = [
    ("GET", "/v1/stagings"),
    ("POST", "/v1/stagings"),
    ("GET", "/v1/stagings/demo"),
    ("DELETE", "/v1/stagings/demo"),
    ("GET", "/v1/stagings/demo/wait?seq=1&timeout_seconds=0"),
    ("GET", "/v1/stagings/demo/logs?seq=1"),
    ("PATCH", "/v1/stagings/demo"),
    ("GET", "/v1/nope"),
    ("GET", "/v1/stagings/%FF"),
    ("POST", "/v1"),
    ("PATCH", "/v1/health"),
];

/// Asserts the 401 of the bearer check: the challenge, and the JSON
/// `unauthorized` body (none on HEAD).
fn unauthorized(reply: &Reply, method: &str) {
    assert_eq!(reply.headers["www-authenticate"], CHALLENGE, "{reply:?}");
    if method == "HEAD" {
        assert_eq!(reply.status, 401);
        assert_eq!(reply.body, "", "{reply:?}");
    } else {
        reply.error(401, "unauthorized");
    }
}

/// `POST /v1/approvals/{id}` behind the bearer check: an account that is no
/// approver is refused with `not_approver` (403) whatever the id, and an
/// approver's id that no staging waits on with `unknown_approval` (404),
/// each changing nothing. (MCP lists its six tools alone: surface.rs.)
#[tokio::test]
async fn an_approval_is_the_approvers_and_only_of_an_id_a_staging_waits_on() {
    let h = Harness::new();
    let path = "/v1/approvals/0123456789abcdef";
    let before = h.store.dump();
    rest(&h, "POST", path, "").await.error(403, "not_approver");
    let approver = token_for(KEY, APPROVER, BASE, 4_000_000_000);
    let reply = send_as(&h.router, Some(&approver), "POST", path, &[], "").await;
    reply.error(404, "unknown_approval");
    unauthorized(
        &send_as(&h.router, None, "POST", path, &[], "").await,
        "POST",
    );
    rest(&h, "GET", path, "")
        .await
        .error(405, "method_not_allowed");
    assert_eq!(h.store.dump(), before);
}

/// The configs' views and approval behind the bearer check: `GET
/// /v1/config` answers `{current, pending}` to any authenticated caller
/// (here the harness's config, approved, and nothing pending);
/// `POST /v1/config/{id}` refuses an account that is no approver with
/// `not_approver` (403) whatever the id, and an approver's id that was
/// never pending with `unknown_config` (404), each changing nothing. (MCP
/// lists its six tools alone: surface.rs.)
#[tokio::test]
async fn the_configs_are_seen_by_any_caller_and_approved_by_approvers_alone() {
    let h = Harness::new();
    let before = h.store.dump();
    let approver = token_for(KEY, APPROVER, BASE, 4_000_000_000);
    let current = |text: &str| {
        let text = text.replace("{instance}", &h.instance);
        let id = sandcastle_core::config::config_id(text.as_bytes());
        let commit = sha(&format!("control-{id}"));
        json!({"current": {"id": id, "commit": commit}, "pending": null})
    };
    for token in [&*TOKEN, &approver] {
        let reply = send_as(&h.router, Some(token), "GET", "/v1/config", &[], "").await;
        assert_eq!(ok(&reply), current(CONFIG));
    }
    let path = "/v1/config/0123456789abcdef";
    let message = rest(&h, "POST", path, "").await.error(403, "not_approver");
    assert!(
        message.contains("demo-agent is not an approver"),
        "{message}"
    );
    let reply = send_as(&h.router, Some(&approver), "POST", path, &[], "").await;
    let message = reply.error(404, "unknown_config");
    assert!(message.contains("0123456789abcdef"), "{message}");
    for (method, path) in [("GET", "/v1/config"), ("POST", path)] {
        unauthorized(
            &send_as(&h.router, None, method, path, &[], "").await,
            method,
        );
    }
    rest(&h, "GET", path, "")
        .await
        .error(405, "method_not_allowed");
    // an approver outside `allow` sees and approves configs, and runs no
    // staging operation
    assert_eq!(h.store.dump(), before);
    let text = CONFIG.replace("allow: [demo-agent, second-agent]", "allow: [demo-agent]");
    let outside = h.router_with(&text, KEY);
    let before = h.store.dump();
    let reply = send_as(&outside, Some(&approver), "GET", "/v1/config", &[], "").await;
    assert_eq!(ok(&reply), current(&text));
    let reply = send_as(&outside, Some(&approver), "POST", path, &[], "").await;
    reply.error(404, "unknown_config");
    for (method, path) in [("GET", "/v1/stagings"), ("POST", "/v1/stagings")] {
        unauthorized(
            &send_as(&outside, Some(&approver), method, path, &[], "").await,
            method,
        );
    }
    assert_eq!(h.store.dump(), before);
}

/// The GitHub double reads the config file as GitHub does: the head of the
/// control repository's default branch through `config::head`; a commit of
/// the repository still after its branch moved on; nothing for a commit of
/// another repository, an unknown commit or a missing file.
#[tokio::test]
async fn the_github_double_reads_the_control_file_at_its_commits() {
    use sandcastle_core::{config, providers::GitHub};
    let h = Harness::new();
    let control = &h.settings.control;
    let first = config::head(&*h.github, control).await.unwrap();
    let text = String::from_utf8(first.bytes.clone()).unwrap();
    assert_eq!(
        config::Config::from_yaml(&text).unwrap().allow,
        h.config.allow
    );
    let changed = text.replace("allow: [demo-agent, second-agent]", "allow: [demo-agent]");
    assert_ne!(changed, text);
    common::push_config(&h.github, &h.settings, &changed);
    let second = config::head(&*h.github, control).await.unwrap();
    assert_ne!(second.commit, first.commit);
    assert_eq!(second.bytes, changed.as_bytes());
    let read = |repo: &'static str, sha: String, path: String| {
        let github = h.github.clone();
        async move { github.file(repo, &sha, &path).await.unwrap() }
    };
    let (repo, path) = ("demo/control", control.path.clone());
    assert_eq!(control.repo, repo);
    assert_eq!(
        read(repo, first.commit.clone(), path.clone()).await,
        Some(first.bytes)
    );
    assert_eq!(
        read("demo/hello", first.commit.clone(), path.clone()).await,
        None
    );
    assert_eq!(read(repo, sha("never-committed"), path).await, None);
    assert_eq!(read(repo, first.commit, "nope.yaml".into()).await, None);
}

#[tokio::test]
async fn without_a_valid_token_every_v1_path_but_health_gets_the_challenge() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    // a token of demo-agent got by exchange, expired an hour on
    let exchange = [
        (
            "grant_type",
            "urn:ietf:params:oauth:grant-type:token-exchange",
        ),
        ("subject_token", GITHUB_USERS[0].0),
        (
            "subject_token_type",
            "urn:ietf:params:oauth:token-type:access_token",
        ),
    ];
    let (status, body) = browser::post_token(&h.router, &exchange).await;
    assert_eq!(status, 200, "{body}");
    let expired = body["access_token"].as_str().unwrap().to_owned();
    h.advance(3600);
    let removed = h.router_with(
        &CONFIG.replace("allow: [demo-agent, second-agent]", "allow: [second-agent]"),
        KEY,
    );
    let other_key = token_for(
        b"another instance's key of 32 b..",
        "demo-agent",
        BASE,
        4_000_000_000,
    );
    let body = json!({"name": "intruder"}).to_string();
    let before = h.store.dump();
    for (router, token) in [
        (&h.router, None),
        (&h.router, Some("wrong")),
        (&h.router, Some(GITHUB_USERS[0].0)),
        (&h.router, Some(expired.as_str())),
        (&h.router, Some(other_key.as_str())),
        (&removed, Some(TOKEN.as_str())),
    ] {
        for (method, path) in GUARDED.iter().copied().chain([("HEAD", "/v1/stagings")]) {
            let reply = send_as(router, token, method, path, &[], &body).await;
            unauthorized(&reply, method);
        }
        let reply = send_as(router, token, "HEAD", "/v1/nope", &[], "").await;
        unauthorized(&reply, "HEAD");
    }
    // a scheme other than Bearer is no token
    let basic = [(
        "authorization",
        HeaderValue::from_static("Basic ZGVtbzpkZW1v"),
    )];
    unauthorized(
        &send_as(&h.router, None, "GET", "/v1/stagings", &basic, "").await,
        "GET",
    );
    assert_eq!(h.store.dump(), before);
    let health = send_as(&h.router, None, "GET", "/v1/health", &[], "").await;
    assert_eq!(
        (health.status, health.json()),
        (200, json!({"status": "ok"}))
    );
}

#[tokio::test]
async fn tokens_of_both_flows_open_a_rest_read() {
    let h = Harness::new();
    let exchange = [
        (
            "grant_type",
            "urn:ietf:params:oauth:grant-type:token-exchange",
        ),
        ("subject_token", GITHUB_USERS[1].0),
        (
            "subject_token_type",
            "urn:ietf:params:oauth:token-type:access_token",
        ),
    ];
    let (status, body) = browser::post_token(&h.router, &exchange).await;
    assert_eq!(status, 200, "{body}");
    let exchanged = body["access_token"].as_str().unwrap().to_owned();
    let code = browser::fresh_code(&h).await;
    let (status, body) = browser::redeem(&h.router, &code, &[]).await;
    assert_eq!(status, 200, "{body}");
    let browsed = body["access_token"].as_str().unwrap().to_owned();
    for token in [exchanged, browsed] {
        let reply = send_as(&h.router, Some(&token), "GET", "/v1/stagings", &[], "").await;
        assert_eq!(ok(&reply), json!({"stagings": []}));
    }
    // a HEAD that passes answers the GET's status and headers, no body
    let head = send_as(&h.router, Some(&TOKEN), "HEAD", "/v1/stagings", &[], "").await;
    assert_eq!((head.status, head.body.as_str()), (200, ""));
    let head = send_as(
        &h.router,
        Some(&TOKEN),
        "HEAD",
        "/v1/stagings/nope",
        &[],
        "",
    )
    .await;
    assert_eq!((head.status, head.body.as_str()), (404, ""));
}

const LINK_PASSWORD: &str = "the stand's link pass-0123";

/// `Authorization: Basic` of `user:password`.
fn basic(user: &str, password: &str) -> HeaderValue {
    HeaderValue::from_str(&format!("Basic {}", encode(&format!("{user}:{password}")))).unwrap()
}

fn encode(text: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(text)
}

#[tokio::test]
async fn the_link_password_guards_full_output_and_shows_nowhere() {
    let h = Harness::new();
    let output = "#1 step\nERROR: the build failed";
    *h.builder.fail.lock().unwrap() = Some(output.into());
    create(&h, "demo", json!({})).await;
    Box::pin(run_ticking(&h, "demo", 1)).await;
    let result = get(&h, "demo").await;
    let link = result["error"]["links"][0].as_str().unwrap().to_owned();
    let path = link.strip_prefix(BASE).unwrap();
    // unset: the link opens as it always did
    assert_eq!(
        h.open(&link).await,
        (200, "text/plain; charset=utf-8".into(), output.into())
    );

    let guarded = sandcastle_server::router(h.ops.clone(), KEY, Some(LINK_PASSWORD), None);
    let mut seen = Vec::new();
    let mut open = async |headers: &[(&str, HeaderValue)]| {
        let reply = send_as(&guarded, None, "GET", path, headers, "").await;
        seen.push(format!("{:?} {}", reply.headers, reply.body));
        reply
    };
    let right = [
        basic("anyone", LINK_PASSWORD),
        basic("", LINK_PASSWORD),
        HeaderValue::from_str(
            &basic("x", LINK_PASSWORD)
                .to_str()
                .unwrap()
                .replace("Basic", "basic"),
        )
        .unwrap(),
    ];
    let wrong = [
        None,
        Some(basic("anyone", "not the password")),
        Some(basic("anyone", &LINK_PASSWORD.to_uppercase())),
        Some(basic(LINK_PASSWORD, "")),
        Some(HeaderValue::from_str(&format!("Bearer {}", *TOKEN)).unwrap()),
        Some(HeaderValue::from_static("Basic !!not-base64!!")),
        // the password alone, with no user name and colon before it
        Some(HeaderValue::from_str(&format!("Basic {}", encode(LINK_PASSWORD))).unwrap()),
    ];
    for header in &wrong {
        let headers: Vec<_> = header
            .iter()
            .map(|v| ("authorization", v.clone()))
            .collect();
        let reply = open(&headers).await;
        assert_eq!(reply.status, 401, "{header:?}: {reply:?}");
        assert_eq!(
            reply.headers["www-authenticate"],
            r#"Basic realm="Sandcastle output", charset="UTF-8""#
        );
        assert!(!reply.body.contains("ERROR"), "{reply:?}");
    }
    for header in &right {
        let reply = open(&[("authorization", header.clone())]).await;
        assert_eq!(
            (reply.status, reply.body.as_str()),
            (200, output),
            "{header:?}"
        );
    }
    // the links in answers do not change, and nothing answers or says the password
    let answers = [
        send_as(&guarded, Some(&TOKEN), "GET", "/v1/stagings/demo", &[], "").await,
        send_as(
            &guarded,
            Some(&TOKEN),
            "GET",
            "/v1/stagings/demo/logs?seq=1",
            &[],
            "",
        )
        .await,
    ];
    assert_eq!(answers[0].json(), result);
    assert_eq!(Ok(answers[1].json()), h.logs("demo", 1).await);
    seen.extend(
        answers
            .iter()
            .map(|a| format!("{:?} {}", a.headers, a.body)),
    );
    seen.extend(h.said());
    let credentials: Vec<_> = right
        .iter()
        .map(|v| v.to_str().unwrap()[6..].to_owned())
        .collect();
    for line in &seen {
        assert!(!line.contains(LINK_PASSWORD), "{line}");
        for credential in &credentials {
            assert!(!line.contains(credential.as_str()), "{line}");
        }
    }
}

/// The CLI's mark makes a command's receipt record the surface `cli`; the
/// same call without it, or with another value, stays `api`. It changes
/// nothing else: the bearer check still comes first.
#[tokio::test]
async fn a_command_marked_by_the_cli_records_the_surface_cli() {
    let h = Harness::new();
    let mark = |value| ("sandcastle-surface", HeaderValue::from_static(value));
    let body = json!({"name": "demo"}).to_string();
    let marked = send_as(
        &h.router,
        Some(&TOKEN),
        "POST",
        "/v1/stagings",
        &[mark("cli")],
        &body,
    )
    .await;
    let id = ok(&marked)["request_id"].as_str().unwrap().to_owned();
    assert_eq!(h.receipt(&id)["surface"], "cli");
    let down = send_as(
        &h.router,
        Some(&TOKEN),
        "DELETE",
        "/v1/stagings/demo",
        &[mark("cli")],
        "",
    )
    .await;
    let id = ok(&down)["request_id"].as_str().unwrap().to_owned();
    assert_eq!(h.receipt(&id)["surface"], "cli");
    let body = json!({"name": "other"}).to_string();
    for headers in [vec![], vec![mark("mcp")]] {
        let plain = send_as(
            &h.router,
            Some(&TOKEN),
            "POST",
            "/v1/stagings",
            &headers,
            &body,
        )
        .await;
        let id = ok(&plain)["request_id"].as_str().unwrap().to_owned();
        assert_eq!(h.receipt(&id)["surface"], "api");
    }
    let refused = send_as(
        &h.router,
        None,
        "POST",
        "/v1/stagings",
        &[mark("cli")],
        &body,
    )
    .await;
    refused.error(401, "unauthorized");
}
