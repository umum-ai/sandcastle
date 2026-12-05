//! The ways in: `/v1/health`, the MCP server at `/mcp` behind the check of
//! Sandcastle's own access tokens, the token endpoint at `/oauth/token` (token
//! exchange and authorization code), the browser flow at `/authorize` and
//! `/oauth/callback`, their discovery documents under `/.well-known/`, and the full outputs of
//! tool runs at their capability links `/logs/<name>/<seq>/<id>` (PRD §11.2,
//! local adapter).

pub mod auth;
mod authorize;
mod mcp;

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{StatusCode, header::CONTENT_TYPE},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use sandcastle_core::ops::Ops;

pub use mcp::{
    CreateStaging, DestroyStaging, GetStaging, GetStagingLogs, Stagings, Tools, WaitStaging,
};

/// The GitHub account a request was authenticated as; handlers read it from
/// the request extensions.
#[derive(Debug, Clone)]
pub struct Account(pub String);

/// `sandcastle reconcile`: one reconciler pass, in the caller's process and
/// on its Ops, launching as `sandcastle reconcile`, then return the lines it
/// prints: one per thing it did, or one saying there was nothing to do.
/// What it starts outlives it.
pub async fn reconcile(ops: &Ops) -> Vec<String> {
    let (mut done, said) = ops.reconcile("sandcastle reconcile").await;
    if done.is_empty() && said == 0 {
        done.push(
            "nothing to do: no receipt to settle, no staging to recover or expire, nothing to sweep or reclaim"
                .into(),
        );
    }
    done
}

/// The axum router of `serve`: it is reached at the config's `public_url`,
/// which prefixes the links it answers, and signs its tokens with `key`.
pub fn router(ops: Arc<Ops>, key: &[u8]) -> Router {
    let auth = auth::Auth::new(ops.clone(), key);
    let tools = Tools::new(ops.clone(), &ops.config.public_url);
    let mcp: StreamableHttpService<Tools, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(tools.clone()),
        Default::default(),
        StreamableHttpServerConfig::default(),
    );
    Router::new()
        .route_service("/mcp", mcp)
        .route_layer(middleware::from_fn_with_state(
            auth.clone(),
            auth::require_token,
        ))
        .route("/oauth/token", post(auth::token))
        .route(
            "/authorize",
            get(authorize::authorize).post(authorize::consent),
        )
        .route("/oauth/callback", get(authorize::callback))
        .route(
            "/.well-known/oauth-protected-resource",
            get(auth::protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(auth::authorization_server),
        )
        .with_state(auth)
        .route("/v1/health", get(health))
        .route("/logs/{name}/{seq}/{id}", get(output).with_state(ops))
}

/// A tool run's full output, read-only and without a bearer: the random id
/// of its link is the capability.
async fn output(
    State(ops): State<Arc<Ops>>,
    Path((name, seq, id)): Path<(String, String, String)>,
) -> Response {
    match ops.output(&name, &seq, &id) {
        Ok(Some(text)) => ([(CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({"status": "ok"}))
}
