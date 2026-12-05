//! The ways in: `/v1/health`, the MCP server at `/mcp` behind its bearer
//! token check, and the full outputs of tool runs at their capability links
//! `/logs/<name>/<seq>/<id>` (PRD §11.2, local adapter).

mod mcp;

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, Request, State},
    http::{
        StatusCode,
        header::{AUTHORIZATION, CONTENT_TYPE},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use sandcastle_core::{config::Config, ops::Ops};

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

/// The axum router of `serve`; `base` is the URL it is reached at (no
/// trailing `/`), which prefixes the links it answers.
pub fn router(ops: Arc<Ops>, base: &str) -> Router {
    let config = ops.config.clone();
    let tools = Tools::new(ops.clone(), base);
    let mcp: StreamableHttpService<Tools, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(tools.clone()),
        Default::default(),
        StreamableHttpServerConfig::default(),
    );
    Router::new()
        .route_service("/mcp", mcp)
        .route_layer(middleware::from_fn_with_state(config, require_token))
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
