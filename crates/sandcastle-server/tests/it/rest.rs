//! REST and MCP agree on staging results, absolute links and request ids.
//! A staging can move between them. The router authenticates first and
//! returns each refusal as JSON with its documented HTTP status.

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

mod access;
mod idempotency;
mod refusals;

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
    h.assert_services_live("demo", &waited).await;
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
    h.assert_staging_removed("demo");
    assert_eq!(logs(&h, "demo", 1).await, events);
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
