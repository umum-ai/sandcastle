//! The ways in: `/v1/health` and the MCP server at `/mcp` behind its bearer
//! token check.

mod mcp;

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use sandcastle_core::{config::Config, ops::Ops};

pub use mcp::{CreateStaging, DestroyStaging, GetStaging, Stagings, Tools, WaitStaging};

/// The GitHub account a request was authenticated as; handlers read it from
/// the request extensions.
#[derive(Debug, Clone)]
pub struct Account(pub String);

/// The axum router of `serve`.
pub fn router(ops: Arc<Ops>) -> Router {
    let config = ops.config.clone();
    let tools = Tools::new(ops);
    let mcp: StreamableHttpService<Tools, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(tools.clone()),
        Default::default(),
        StreamableHttpServerConfig::default(),
    );
    Router::new()
        .route_service("/mcp", mcp)
        .route_layer(middleware::from_fn_with_state(config, require_token))
        .route("/v1/health", get(health))
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({"status": "ok"}))
}

/// Only the token of an allowed account from the instance config passes.
async fn require_token(
    State(config): State<Arc<Config>>,
    mut request: Request,
    next: Next,
) -> Response {
    let account = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .and_then(|token| config.account_for_token(token))
        .map(str::to_owned);
    match account {
        Some(account) => {
            request.extensions_mut().insert(Account(account));
            next.run(request).await
        }
        None => StatusCode::UNAUTHORIZED.into_response(),
    }
}
