//! The requests a test sends the router: MCP calls, webhook deliveries.

use std::time::Duration;

use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use sandcastle_core::staging::rfc3339;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{TOKEN, WEBHOOK_SECRET};

pub async fn send(router: Router, request: Request<Body>) -> (u16, String) {
    let response = router.oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

/// A tool call over MCP on `router`, for a task of its own: `Ok(structured
/// result)` or `Err(error text)`.
pub async fn call(router: Router, tool: &str, arguments: Value) -> Result<Value, String> {
    call_as(router, &TOKEN, tool, arguments).await
}

/// A tool call over MCP on `router` with the bearer `token`.
pub async fn call_as(
    router: Router,
    token: &str,
    tool: &str,
    arguments: Value,
) -> Result<Value, String> {
    let params = json!({"name": tool, "arguments": arguments});
    let (status, body) = send(router, mcp(Some(token), "tools/call", params)).await;
    assert_eq!(status, 200, "{body}");
    let result = &rpc_result(&body)["result"];
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    if result["isError"] == true {
        Err(text.to_owned())
    } else {
        Ok(result["structuredContent"].clone())
    }
}

/// The JSON-RPC message of an MCP answer, sent as JSON or as one SSE event.
pub fn rpc_result(body: &str) -> Value {
    let json = body
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim)
        .rfind(|data| data.starts_with('{'))
        .unwrap_or(body);
    serde_json::from_str(json).unwrap_or_else(|e| panic!("{e}: {body}"))
}

/// A request of an MCP 2026-07-28 client: stateless, with the protocol
/// version, client info and method in `_meta` and the headers.
pub fn mcp(token: Option<&str>, method: &str, params: Value) -> Request<Body> {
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

/// An `issue_comment` `created` of comment `id` by demo-agent with `body` on
/// issue `number` of `repo`, created `at` (since the epoch), in GitHub's
/// shape.
pub fn comment_event(id: u64, repo: &str, number: u64, body: &str, at: Duration) -> Value {
    let user = json!({"login": "demo-agent", "id": 1, "type": "User"});
    // GitHub's `created_at`, to the second
    let created_at = rfc3339(Duration::from_secs(at.as_secs()));
    json!({
        "action": "created",
        "issue": {"number": number, "title": "An issue", "state": "open", "user": user},
        "comment": {"id": id, "body": body, "user": user, "created_at": created_at},
        "repository": {"full_name": repo, "name": repo.split('/').nth(1)},
        "sender": user,
        "installation": {"id": 1},
    })
}

/// Delivers `event` to `router`'s webhook signed with the harness's
/// secret, as GitHub does: the status.
pub async fn deliver_to(router: Router, event: &Value) -> u16 {
    let body = serde_json::to_vec(event).unwrap();
    let signed = sandcastle_core::webhook::signature(WEBHOOK_SECRET.as_bytes(), &body);
    let request = Request::post(sandcastle_server::WEBHOOK_PATH)
        .header("content-type", "application/json")
        .header("x-github-event", "issue_comment")
        .header("x-hub-signature-256", signed)
        .body(Body::from(body))
        .unwrap();
    send(router, request).await.0
}
