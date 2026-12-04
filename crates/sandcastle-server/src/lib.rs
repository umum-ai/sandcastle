//! `serve`: `/v1/health` and the MCP server at `/mcp` (rmcp, streamable HTTP,
//! stateless) behind a bearer-token check. No staging state lives here: every
//! tool writes to or reads from the Store; create and destroy are admitted
//! (receipt, refs pinned, journal) before they answer.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};
use sandcastle_core::config::Config;
use sandcastle_core::provider::{Executor, Store};
use sandcastle_core::{ops, reconcile};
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
    /// The account the token stands for: the receipts' actor.
    pub actor: String,
    /// Base URL of the GitHub REST API, for admission.
    pub github_url: String,
}

impl App {
    /// One reconciler pass (PRD §7.5) over this instance's Store.
    pub fn reconcile(&self) -> anyhow::Result<reconcile::Report> {
        let github = sandcastle_github::GitHub::new(&self.github_url);
        reconcile::pass(
            self.store.as_ref(),
            self.executor.as_ref(),
            &github,
            &self.config,
        )
    }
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
    /// Makes retries idempotent: [a-z0-9_-], 1-64 characters. A repeat returns
    /// the first call's handle (or refusal). Generated when absent.
    request_id: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct DestroyArgs {
    /// Staging name.
    name: String,
    /// As for create_staging.
    request_id: Option<String>,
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

    /// Runs a blocking core operation off the async workers.
    async fn blocking<T: serde::Serialize + Send + 'static>(
        &self,
        op: impl FnOnce(&App) -> anyhow::Result<T> + Send + 'static,
    ) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        let value = tokio::task::spawn_blocking(move || op(&app))
            .await
            .map_err(|e| ErrorData::internal_error(e.to_string(), None))?
            .map_err(invalid)?;
        structured(value)
    }

    fn request(&self, id: Option<String>, name: String, overrides: Vec<String>) -> ops::Request {
        ops::Request {
            id,
            actor: self.app.actor.clone(),
            surface: "mcp".into(),
            name,
            overrides,
        }
    }

    #[tool(
        description = "Create or update a staging. Resolves every ref to a commit SHA before \
        answering (an unknown ref is refused), then returns its handle (name, seq) and \
        request_id; follow it with wait_staging. The latest command for a name wins."
    )]
    async fn create_staging(
        &self,
        Parameters(args): Parameters<CreateArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let request = self.request(args.request_id, args.name, args.overrides);
        self.blocking(move |app| {
            let github = sandcastle_github::GitHub::new(&app.github_url);
            ops::create(
                app.store.as_ref(),
                app.executor.as_ref(),
                &github,
                &app.config,
                &request,
            )
        })
        .await
    }

    #[tool(
        description = "Destroy a staging. Returns its handle (name, seq) and request_id at \
        once; follow it with wait_staging."
    )]
    async fn destroy_staging(
        &self,
        Parameters(args): Parameters<DestroyArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let request = self.request(args.request_id, args.name, vec![]);
        self.blocking(move |app| {
            let github = sandcastle_github::GitHub::new(&app.github_url);
            ops::destroy(
                app.store.as_ref(),
                app.executor.as_ref(),
                &github,
                &app.config,
                &request,
            )
        })
        .await
    }

    #[tool(
        description = "The current state of a staging: {result: the sandcastle-result/v1 \
        block, step: the step running now or null, starts: the executions started for its \
        seq, superseded_by: null}."
    )]
    async fn get_staging(
        &self,
        Parameters(args): Parameters<NameArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.blocking(move |app| ops::get(app.store.as_ref(), &app.config, &args.name))
            .await
    }

    #[tool(
        description = "Wait until the run of a handle's seq is terminal (ready, failed, \
        destroyed), a newer command replaced it, or the timeout passes. Returns {result: the \
        current sandcastle-result/v1 block, step, starts, superseded_by: the seq that replaced this \
        one before it finished, or null}."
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
            let (reply, over) = ops::status(
                self.app.store.as_ref(),
                &self.app.config,
                &args.name,
                Some(args.seq),
            )
            .map_err(invalid)?;
            if over || tokio::time::Instant::now() >= deadline {
                return structured(reply);
            }
            tokio::time::sleep(POLL.min(deadline - tokio::time::Instant::now())).await;
        }
    }

    #[tool(
        description = "The live (not destroyed) stagings, failed ones included: \
        {stagings: [{name, seq, status, composition, expires_at}]}."
    )]
    async fn list_stagings(&self) -> Result<CallToolResult, ErrorData> {
        self.blocking(|app| {
            ops::list(app.store.as_ref(), &app.config)
                .map(|stagings| serde_json::json!({ "stagings": stagings }))
        })
        .await
    }
}

#[tool_handler(
    name = "sandcastle",
    instructions = "Sandcastle creates throwaway stagings. create_staging returns a handle at \
        once; wait_staging on its seq returns the sandcastle-result/v1 block (status ready with \
        urls, or failed with error.step, message and excerpt) under `result`. Pass a request_id \
        to make a retry safe. The latest command for a name wins: a wait on a replaced seq \
        returns at once with superseded_by. destroy_staging tears it down; list_stagings shows \
        the live ones."
)]
impl ServerHandler for Mcp {}

#[cfg(test)]
mod tests {
    #[test]
    fn same_compares_bytes() {
        assert!(super::same(b"abc", b"abc"));
        assert!(!super::same(b"abc", b"abd"));
        assert!(!super::same(b"abc", b"ab"));
    }
}
