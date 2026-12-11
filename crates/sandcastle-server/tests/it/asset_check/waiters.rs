//! Nobody waits for a repeat: commands, statuses and lists answer while the
//! check is repeated, and `wait` at its own deadline.

use axum::{body::Body, http::Request};
use serde_json::Value;

use super::*;
use crate::common::{BASE, KEY, token_for};

/// A REST call of demo-agent: its JSON.
async fn rest(h: &Harness, method: &str, path: &str, body: &str) -> Value {
    let token = token_for(KEY, "demo-agent", BASE, 4_000_000_000);
    let request = Request::builder().method(method).uri(path);
    let request = request.header("authorization", format!("Bearer {token}"));
    let request = request.body(Body::from(body.to_owned())).unwrap();
    let (status, answer) = h.send(request).await;
    assert_eq!(status, 200, "{method} {path}: {answer}");
    serde_json::from_str(&answer).unwrap()
}

/// Over MCP and over REST, which the CLI calls.
#[tokio::test]
async fn while_the_check_is_repeated_others_are_answered_at_once_and_a_wait_at_its_deadline() {
    let h = harness();
    h.registry.checks.always(Fault::Silent);
    h.create("aa", json!({})).await.unwrap();
    let (_, run) = h.spawn_run("aa", 1);
    // the second attempt, under way
    while h.registry.checks.count() < 2 {
        h.clock.until_sleeping(1).await;
        h.advance(1);
        tokio::task::yield_now().await;
    }
    let now = h.now();
    let converging = |v: &Value| assert_eq!(v["status"], "converging", "{v}");
    converging(&h.get("aa").await.unwrap());
    converging(&rest(&h, "GET", "/v1/stagings/aa", "").await);
    h.list().await.unwrap();
    rest(&h, "GET", "/v1/stagings", "").await;
    h.create("bb", json!({})).await.unwrap();
    rest(&h, "POST", "/v1/stagings", r#"{"name": "cc"}"#).await;
    assert_eq!(h.now(), now, "the clock moved");

    let path = "/v1/stagings/aa/wait?seq=1&timeout_seconds=50";
    let waits = async { tokio::join!(h.wait("aa", 1, 50), rest(&h, "GET", path, "")) };
    let (mcp, http) = h.driven(waits).await;
    converging(&mcp.unwrap());
    converging(&http);
    // a second more when the clock moved on before both answers were read
    let waited = h.now().checked_sub(now).unwrap().as_secs();
    assert!((50..=51).contains(&waited), "{waited}");
    assert!(h.registry.checks.count() > 2);
    assert!(!run.is_finished());
    run.abort();
}
