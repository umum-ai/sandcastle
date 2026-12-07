//! Every refusal is a JSON code under its documented status.

use super::*;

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
