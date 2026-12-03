//! `serve`: `/v1/health` and the MCP server at `/mcp` (rmcp, streamable HTTP,
//! stateless) behind a bearer-token check. No staging state lives here: every
//! tool writes to or reads from the Store.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ServerCapabilities, ServerConfig};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};
use sandcastle_core::config::Config;
use sandcastle_core::ops;
use sandcastle_core::provider::{Executor, Store};
use serde::Deserialize;

/// The longest `wait_staging` may block (PRD §6.1).
const MAX_WAIT: Duration = Duration::from_secs(15 * 60);
const POLL: Duration = Duration::from_millis(250);

pub struct App {
    pub store: Box<dyn Store>,
    pub executor: Box<dyn Executor>,
    pub config: Config,
    /// The bearer token `/mcp` accepts.
    pub token: String,
}

pub async fn serve(listener: tokio::net::TcpListener, app: Arc<App>) -> std::io::Result<()> {
    axum::serve(listener, router(app)).await
}

pub fn router(app: Arc<App>) -> Router {
    let mcp = StreamableHttpService::new(
        {
            let app = app.clone();
            move || Ok(Mcp::new(app.clone()))
        },
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true),
    );
    Router::new()
        .route_service("/mcp", mcp)
        .route_layer(middleware::from_fn_with_state(app, require_token))
        .route(
            "/v1/health",
            get(|| async { axum::Json(serde_json::json!({"status": "ok"})) }),
        )
}

/// Constant-time comparison of two byte strings.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn require_token(State(app): State<Arc<App>>, request: Request, next: Next) -> Response {
    let presented = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    if presented.is_empty() || !same(presented.as_bytes(), app.token.as_bytes()) {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            "a valid bearer token is required\n",
        )
            .into_response();
    }
    next.run(request).await
}

#[derive(Clone)]
struct Mcp {
    app: Arc<App>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct CreateArgs {
    /// Staging name: lowercase [a-z][a-z0-9-]*, 2-29 characters.
    name: String,
    /// Composition overrides `svc=ref`, ref being a branch or a commit SHA.
    #[serde(default)]
    overrides: Vec<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct NameArgs {
    /// Staging name.
    name: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct WaitArgs {
    /// Staging name.
    name: String,
    /// The seq of the handle to wait for.
    seq: u64,
    /// Seconds to wait at most (default and maximum 900).
    timeout: Option<u64>,
}

fn invalid(e: anyhow::Error) -> ErrorData {
    ErrorData::invalid_params(format!("{e:#}"), None)
}

fn structured(value: impl serde::Serialize) -> Result<CallToolResult, ErrorData> {
    serde_json::to_value(value)
        .map(CallToolResult::structured)
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))
}

#[tool_router]
impl Mcp {
    fn new(app: Arc<App>) -> Mcp {
        Mcp { app }
    }

    #[tool(
        description = "Create or update a staging. Returns its handle (name, seq) at once; \
        follow it with wait_staging."
    )]
    async fn create_staging(
        &self,
        Parameters(args): Parameters<CreateArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let app = &self.app;
        let handle = ops::create(
            app.store.as_ref(),
            app.executor.as_ref(),
            &app.config,
            &args.name,
            &args.overrides,
        )
        .map_err(invalid)?;
        structured(handle)
    }

    #[tool(
        description = "Destroy a staging. Returns its handle (name, seq) at once; \
        follow it with wait_staging."
    )]
    async fn destroy_staging(
        &self,
        Parameters(args): Parameters<NameArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let app = &self.app;
        let handle =
            ops::destroy(app.store.as_ref(), app.executor.as_ref(), &args.name).map_err(invalid)?;
        structured(handle)
    }

    #[tool(description = "The current sandcastle-result/v1 block of a staging.")]
    async fn get_staging(
        &self,
        Parameters(args): Parameters<NameArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        structured(ops::get(self.app.store.as_ref(), &args.name).map_err(invalid)?)
    }

    #[tool(
        description = "Wait until the run of a handle's seq is terminal (ready, failed, \
        destroyed) or the timeout passes; returns the sandcastle-result/v1 block either way."
    )]
    async fn wait_staging(
        &self,
        Parameters(args): Parameters<WaitArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let timeout = args
            .timeout
            .map_or(MAX_WAIT, Duration::from_secs)
            .min(MAX_WAIT);
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let (block, done) =
                ops::settled(self.app.store.as_ref(), &args.name, args.seq).map_err(invalid)?;
            if done || tokio::time::Instant::now() >= deadline {
                return structured(block);
            }
            tokio::time::sleep(POLL.min(deadline - tokio::time::Instant::now())).await;
        }
    }
}

#[tool_handler]
impl ServerHandler for Mcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(
            "Sandcastle creates throwaway stagings. create_staging returns a handle at once; \
             wait_staging on its seq returns the sandcastle-result/v1 block (status ready with \
             urls, or failed with error.step, message and excerpt). destroy_staging tears it down.",
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn same_compares_bytes() {
        assert!(super::same(b"abc", b"abc"));
        assert!(!super::same(b"abc", b"abd"));
        assert!(!super::same(b"abc", b"ab"));
    }
}
