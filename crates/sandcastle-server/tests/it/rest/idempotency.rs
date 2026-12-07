//! `Idempotency-Key`: MCP's request id, replayed, refused when malformed
//! and told to come back while its admission is in progress.

use super::*;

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
                .create(
                    &sender,
                    Some("demo"),
                    &std::collections::BTreeMap::default(),
                )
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
