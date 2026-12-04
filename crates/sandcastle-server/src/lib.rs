//! `serve`: `/v1/health`, the MCP server at `/mcp` (rmcp, streamable HTTP,
//! stateless) and the full logs failures link (`/v1/logs/<name>/<seq>/<log>`,
//! plain text), both behind a bearer-token check. No staging state lives
//! here: every tool writes to or reads from the Store; create and destroy
//! are admitted (receipt, refs pinned, journal) before they answer.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use rmcp::handler::server::tool::Extension;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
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
    /// The base of a failed expiry destroy's retry interval
    /// (`SANDCASTLE_EXPIRY_RETRY`, PRD §7.5): min(base·2^k, 6 h) after the
    /// k-th failed attempt ended.
    pub expiry_retry: Duration,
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
            self.expiry_retry,
        )
    }
}

pub async fn serve(listener: tokio::net::TcpListener, app: Arc<App>) -> std::io::Result<()> {
    axum::serve(listener, router(app)).await
}

pub fn router(app: Arc<App>) -> Router {
    let logs = app.clone();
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
        .route(
            "/v1/logs/{name}/{seq}/{log}",
            get(move |Path((name, seq, log)): Path<(String, u64, String)>| {
                let app = logs.clone();
                async move { full_log(app, name, seq, log).await }
            }),
        )
        .route_layer(middleware::from_fn_with_state(app, require_token))
        .route(
            "/v1/health",
            get(|| async { axum::Json(serde_json::json!({"status": "ok"})) }),
        )
}

/// The full log a failure links, as text; 404 when the seq was never issued,
/// belongs to a life a destroy ended (the staging's or an earlier one) or
/// kept no such log.
async fn full_log(app: Arc<App>, name: String, seq: u64, log: String) -> Response {
    let found = tokio::task::spawn_blocking(move || ops::log(app.store.as_ref(), &name, seq, &log))
        .await
        .map_err(anyhow::Error::from)
        .and_then(|found| found);
    match found {
        Ok(Some(text)) => {
            ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response()
        }
        Ok(None) => (StatusCode::NOT_FOUND, "no such log\n").into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}\n")).into_response(),
    }
}

/// The base URL the caller reached `serve` at (its `Host` header).
fn base(parts: &Parts) -> Option<String> {
    let host = parts.headers.get(header::HOST)?.to_str().ok()?;
    Some(format!("http://{host}"))
}

/// Renders every `links` entry kept as a path absolute for `base`.
fn absolute(value: &mut serde_json::Value, base: Option<&str>) {
    let Some(base) = base else {
        return;
    };
    match value {
        serde_json::Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                match (key.as_str(), value) {
                    ("links", serde_json::Value::Array(links)) => {
                        for link in links {
                            if let Some(path) = link.as_str().filter(|l| l.starts_with('/')) {
                                *link = format!("{base}{path}").into();
                            }
                        }
                    }
                    (_, value) => absolute(value, Some(base)),
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(|v| absolute(v, Some(base))),
        _ => {}
    }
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
struct LogsArgs {
    /// Staging name.
    name: String,
    /// The seq whose run to read; the staging's current seq when absent.
    seq: Option<u64>,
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

/// A refusal, or a failure to serve a call that got past the protocol: a
/// tool result with `isError: true` and its message, never a JSON-RPC error.
fn refused(message: impl std::fmt::Display) -> Result<CallToolResult, ErrorData> {
    Ok(CallToolResult::error(vec![ContentBlock::text(
        message.to_string(),
    )]))
}

/// The structured answer, its links absolute for `base`.
fn rendered(value: impl serde::Serialize, base: Option<&str>) -> Result<CallToolResult, ErrorData> {
    match serde_json::to_value(value) {
        Ok(mut value) => {
            absolute(&mut value, base);
            Ok(CallToolResult::structured(value))
        }
        Err(e) => refused(e),
    }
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
        self.blocking_at(None, op).await
    }

    /// As `blocking`, its links rendered absolute for `base`.
    async fn blocking_at<T: serde::Serialize + Send + 'static>(
        &self,
        base: Option<String>,
        op: impl FnOnce(&App) -> anyhow::Result<T> + Send + 'static,
    ) -> Result<CallToolResult, ErrorData> {
        let app = self.app.clone();
        match tokio::task::spawn_blocking(move || op(&app)).await {
            Ok(Ok(value)) => rendered(value, base.as_deref()),
            Ok(Err(e)) => refused(format!("{e:#}")),
            Err(e) => refused(e),
        }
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
        Extension(parts): Extension<Parts>,
        Parameters(args): Parameters<NameArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.blocking_at(base(&parts), move |app| {
            ops::get(app.store.as_ref(), &app.config, &args.name)
        })
        .await
    }

    #[tool(
        description = "The events of one run of a staging: {name, seq, events: [{at, event, \
        ...}] in order (steps started and finished, builds, the IaC binary and version, \
        migration jobs, probes, failures), dropped: events dropped past the bound, error: \
        {step, message, excerpt, links} of a failed or needs_attention run or null}. seq defaults to the current \
        one. links are URLs of the failing tool's full log on this server, opened with the \
        same Authorization: Bearer header as /mcp. Refused for an unknown name, a seq never \
        issued, a destroyed staging and a seq of a life a destroy ended."
    )]
    async fn get_staging_logs(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(args): Parameters<LogsArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.blocking_at(base(&parts), move |app| {
            ops::logs(app.store.as_ref(), &args.name, args.seq)
        })
        .await
    }

    #[tool(
        description = "Wait until the run of a handle's seq is terminal (ready, failed, \
        needs_attention, destroyed) or the timeout passes. Returns {result: the sandcastle-result/v1 block, \
        step, starts, superseded_by: null}. An older seq answers at once with its own \
        outcome: superseded_by the seq that replaced it before it finished (result.status \
        converging), else its terminal status and error; its result carries that seq, status \
        and error only. Refused at once for a seq never issued, one of a life a destroy ended \
        and one whose outcome is not recorded (before milestone 9)."
    )]
    async fn wait_staging(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(args): Parameters<WaitArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let timeout = args
            .timeout
            .map_or(MAX_WAIT, Duration::from_secs)
            .min(MAX_WAIT);
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let app = self.app.clone();
            let name = args.name.clone();
            let status = tokio::task::spawn_blocking(move || {
                ops::status(app.store.as_ref(), &app.config, &name, Some(args.seq))
            })
            .await;
            let (reply, over) = match status {
                Ok(Ok(status)) => status,
                Ok(Err(e)) => return refused(format!("{e:#}")),
                Err(e) => return refused(e),
            };
            if over || tokio::time::Instant::now() >= deadline {
                return rendered(reply, base(&parts).as_deref());
            }
            tokio::time::sleep(POLL.min(deadline - tokio::time::Instant::now())).await;
        }
    }

    #[tool(description = "The live (not destroyed) stagings, failed and \
        needs_attention ones included: \
        {stagings: [{name, seq, status, composition, expires_at}]}.")]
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
        urls, or failed with error.step, message, excerpt and links to the full log, or \
        needs_attention with an error saying what a person must do) under `result`; get_staging_logs returns a run's events. Pass a request_id \
        to make a retry safe; a refusal is a tool result with isError and its message. The \
        latest command for a name wins: a wait on a replaced seq returns at once with \
        superseded_by. A create of a new name is refused when limits.stagings is reached. destroy_staging tears it down; list_stagings shows \
        the live ones."
)]
impl ServerHandler for Mcp {}

#[cfg(test)]
mod tests {
    #[test]
    fn links_kept_as_paths_are_rendered_absolute() {
        let mut value = serde_json::json!({
            "result": {"error": {"links": ["/v1/logs/demo/2/apply"]}},
            "events": [{"event": "failed", "links": ["/v1/logs/demo/2/apply", "http://x/y"]}],
        });
        super::absolute(&mut value, Some("http://127.0.0.1:9"));
        assert_eq!(
            value["result"]["error"]["links"][0],
            "http://127.0.0.1:9/v1/logs/demo/2/apply"
        );
        assert_eq!(value["events"][0]["links"][1], "http://x/y");
    }

    #[test]
    fn same_compares_bytes() {
        assert!(super::same(b"abc", b"abc"));
        assert!(!super::same(b"abc", b"abd"));
        assert!(!super::same(b"abc", b"ab"));
    }
}
