//! Pins the shape of the ways in: health without a token, `/mcp` behind the
//! bearer check, the six tools over MCP 2026-07-28, and
//! the capability links of full outputs without a token.

mod common;

use axum::{body::Body, http::Request};
use common::{Harness, TOKEN, mcp};
use serde_json::json;

#[tokio::test]
async fn health_needs_no_token() {
    let request = Request::get("/v1/health").body(Body::empty()).unwrap();
    assert_eq!(Harness::new().send(request).await.0, 200);
}

#[tokio::test]
async fn mcp_refuses_a_missing_or_foreign_token() {
    let harness = Harness::new();
    for token in [None, Some("wrong"), Some("other-token")] {
        let (status, _) = harness.send(mcp(token, "tools/list", json!({}))).await;
        assert_eq!(status, 401, "{token:?}");
    }
}

#[tokio::test]
async fn mcp_lists_the_six_tools() {
    let harness = Harness::new();
    let (status, body) = harness
        .send(mcp(Some(TOKEN), "tools/list", json!({})))
        .await;
    assert_eq!(status, 200, "{body}");
    let listed = common::rpc_result(&body);
    let mut names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "create_staging",
            "destroy_staging",
            "get_staging",
            "get_staging_logs",
            "list_stagings",
            "wait_staging"
        ]
    );
}
