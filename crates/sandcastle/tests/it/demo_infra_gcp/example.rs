//! The stand's two-service example on the Google Cloud doubles: its config
//! ([`two_services`]), the files the double's `assets` stage exports
//! ([`FILES`]), and a create of it over MCP, the CLI and a comment (REST's
//! is `walk::ready`), each settled to the result its seq ended with.

use std::sync::Arc;

use axum::{body::Body, extract::Request};
use sandcastle_core::{
    clock::Clock,
    faults::Faults,
    staging::{ResultBlock, Status},
};
use serde_json::json;

use crate::{
    common::router::{call_as, comment_event, send},
    gcp_installations::cli,
    gcp_world::{AGENT, Serve, Stand, exchange, tofu::Files, two_services, walk::approve},
};

/// What the `assets` stage of `site` exports on the double.
pub const FILES: [(&str, &str); 2] = [
    ("index.html", "<h1>Assets of the example</h1>\n"),
    ("css/site.css", "body {}\n"),
];

/// [`FILES`] as the tofu double reads an asset directory.
pub fn files() -> Files {
    let files = FILES
        .iter()
        .map(|(p, t)| ((*p).into(), Ok(t.as_bytes().to_vec())));
    files.collect()
}

/// The stand on the example's config, with room for a staging per way in,
/// its stack declaring hello's migration job, its `assets` stage exporting
/// [`FILES`]; and its `serve`.
pub async fn stand() -> (Arc<Stand>, Serve) {
    let config = two_services().replace("stagings: 2", "stagings: 4");
    let stand = Stand::new(&config).await;
    *stand.tofu.migrate.lock().unwrap() = 1;
    stand.google.build.export("assets", &FILES, &[]);
    let serve = stand.serve(Faults::default());
    (stand, serve)
}

/// The result the next execution ends with, approved first when it waits
/// for it.
async fn settled(stand: &Stand, serve: &Serve) -> ResultBlock {
    let result = stand.finished().await.result.unwrap();
    if result.status != Status::AwaitingApproval {
        return result;
    }
    approve(stand, serve, &result.approval.unwrap().id).await.1
}

/// The create of `name` by the MCP tool `create_staging`.
pub async fn over_mcp(stand: &Stand, serve: &Serve, name: &str) -> ResultBlock {
    let agent = exchange(&serve.router, AGENT).await;
    let args = json!({"name": name});
    let handle = call_as(serve.router.clone(), &agent, "create_staging", args).await;
    handle.unwrap_or_else(|e| panic!("{e}"));
    settled(stand, serve).await
}

/// The create of `name` by `sandcastle create`, the agent logged in.
pub async fn from_the_cli(stand: &Stand, serve: &Serve, name: &str) -> ResultBlock {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(axum::serve(listener, serve.router.clone()).into_future());
    let dir = tempfile::tempdir().unwrap();
    let tokens = dir.path().to_str().unwrap();
    let login = ["login", "--github-token"];
    let [code, _, err] = cli(stand, &url, tokens, &format!("{AGENT}\n"), &login).await;
    assert_eq!(code, "0", "{err}");
    let [code, _, err] = cli(stand, &url, tokens, "", &["create", name]).await;
    assert_eq!(code, "0", "{err}");
    settled(stand, serve).await
}

/// The create by the agent's comment `sandcastle create` on `demo/hello`'s
/// issue 1, signed with the stand's webhook secret: the staging `hello-1`.
pub async fn by_comment(stand: &Stand, serve: &Serve) -> ResultBlock {
    let event = comment_event(1, "demo/hello", 1, "sandcastle create", stand.clock.now());
    let body = serde_json::to_vec(&event).unwrap();
    let request = Request::post(sandcastle_server::WEBHOOK_PATH)
        .header("content-type", "application/json")
        .header("x-github-event", "issue_comment")
        .header(
            "x-hub-signature-256",
            sandcastle_core::webhook::signature(b"hook", &body),
        )
        .body(Body::from(body))
        .unwrap();
    let (status, answer) = send(serve.router.clone(), request).await;
    assert_eq!(status, 202, "{answer}");
    settled(stand, serve).await
}
