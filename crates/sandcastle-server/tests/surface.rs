//! Pins the shape of the ways in: health without a token, `/mcp` behind the
//! bearer check, the three tools over MCP 2026-07-28.

use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use sandcastle_core::config::Config;
use serde_json::{Value, json};
use tower::ServiceExt;

const CONFIG: &str = r#"
version: 1
cloud: {adapter: local, local: {instance: test, data: /nonexistent}}
allow: [demo-agent]
tokens: {demo-agent: good-token, someone-else: other-token}
github: {url: "http://127.0.0.1:1"}
env: {TF_VAR_instance: test}
stack: {repo: demo/infra, path: stack}
services:
  hello: {repo: demo/hello, build: {dockerfile: Dockerfile}}
"#;

async fn send(request: Request<Body>) -> (u16, String) {
    let router = sandcastle_server::router(Config::from_yaml(CONFIG).unwrap());
    let response = router.oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

fn mcp(token: Option<&str>, method: &str, params: Value) -> Request<Body> {
    let mut params = params;
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "0"},
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let mut request = Request::post("/mcp")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", method);
    if let Some(name) = params["name"].as_str() {
        request = request.header("mcp-name", name);
    }
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    request.body(Body::from(body.to_string())).unwrap()
}

#[tokio::test]
async fn health_needs_no_token() {
    let request = Request::get("/v1/health").body(Body::empty()).unwrap();
    assert_eq!(send(request).await.0, 200);
}

#[tokio::test]
async fn mcp_refuses_a_missing_or_foreign_token() {
    for token in [None, Some("wrong"), Some("other-token")] {
        let (status, _) = send(mcp(token, "tools/list", json!({}))).await;
        assert_eq!(status, 401, "{token:?}");
    }
}

#[tokio::test]
async fn mcp_lists_the_three_tools() {
    let (status, body) = send(mcp(Some("good-token"), "tools/list", json!({}))).await;
    assert_eq!(status, 200, "{body}");
    for tool in ["create_staging", "get_staging", "wait_staging"] {
        assert!(body.contains(tool), "{tool} missing from {body}");
    }
}

#[tokio::test]
async fn create_staging_refuses_a_bad_name() {
    let params = json!({"name": "create_staging", "arguments": {"name": "Bad_Name"}});
    let (status, body) = send(mcp(Some("good-token"), "tools/call", params)).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("invalid_name"), "{body}");
    assert!(body.contains(r#""isError":true"#), "{body}");
}
