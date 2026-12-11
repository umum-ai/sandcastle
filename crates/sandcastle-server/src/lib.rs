//! The ways in: `/v1/health`, REST under `/v1` and the MCP server at `/mcp`, both behind the check of
//! Sandcastle's own access tokens, the token endpoint at `/oauth/token` (token
//! exchange and authorization code), the browser flow at `/authorize` and
//! `/oauth/callback`, their discovery documents under `/.well-known/`, and the full outputs of
//! tool runs at their capability links `/logs/<name>/<seq>/<id>` (PRD §11.2,
//! local adapter), behind the instance's link password when it has one, and
//! GitHub's webhook deliveries at [`WEBHOOK_PATH`], behind their signature.

pub mod auth;
mod authorize;
mod links;
mod mcp;
mod rest;
mod skills;
mod webhook;

use std::sync::Arc;

use axum::{
    Router,
    extract::{Path, State},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE},
    },
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::Engine as _;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use sandcastle_core::ops::Ops;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub use mcp::{
    CreateStaging, DestroyStaging, GetStaging, GetStagingLogs, Stagings, Tools, WaitStaging,
};
pub use webhook::{COMMENT_SURFACE, WEBHOOK_PATH};

/// The client id every instance knows as the Sandcastle CLI's.
///
/// With nothing in its config: `/authorize` accepts for it only a loopback redirect URI
/// `http://127.0.0.1:<port>` or `http://[::1]:<port>` followed by
/// [`CLI_CALLBACK_PATH`], on any port (RFC 8252 §7.3, §8.4).
pub const CLI_CLIENT_ID: &str = "sandcastle-cli";
/// The path of GitHub's sign-in callback, under the instance's `public_url`:
/// the GitHub App's callback URL.
pub const GITHUB_CALLBACK_PATH: &str = "/oauth/callback";
/// The path of the CLI's loopback callback.
pub const CLI_CALLBACK_PATH: &str = "/callback";
/// The header by which the CLI marks its REST requests.
///
/// With the value `cli`: a command so marked records the surface `cli` in its receipt. It
/// is attribution, not authority.
pub const SURFACE_HEADER: &str = "sandcastle-surface";

/// The GitHub account a request was authenticated as; handlers read it from
/// the request extensions.
#[derive(Debug, Clone)]
pub struct Account(pub String);

/// `sandcastle reconcile`: one reconciler pass.
///
/// In the caller's process and
/// on its Ops, launching as `sandcastle reconcile`; then, with the bot's
/// comments ([`Ops::with_comments`]), the replies owed are posted or edited
/// as `serve`'s pass does ([`Ops::publish`]). Return the lines it prints:
/// one per thing it did, or one saying there was nothing to do. What it
/// starts outlives it.
pub async fn reconcile(ops: &Ops) -> Vec<String> {
    pass(ops).await.unwrap_or_else(|failed| failed.lines)
}

/// A pass that could not do its work: the Store failed it (on `gcp`, or
/// Google's credentials), and its lines so far.
#[derive(Debug)]
pub struct Failed {
    pub lines: Vec<String>,
    pub error: String,
}

/// `sandcastle reconcile` as its process runs it: its lines said as each
/// pass ends ([`Ops::say`]).
///
/// One pass; where passes are launched (gcp), then one more while
/// any is due ([`Ops::goes_on`]), so that what comes due inside a pass waits
/// for no other execution.
///
/// # Errors
///
/// The failure of the Store that failed a pass, the last then.
pub async fn passes(ops: &Ops) -> Result<(), String> {
    let began = ops.clock.now();
    loop {
        let (lines, failed) = match pass(ops).await {
            Ok(lines) => (lines, None),
            Err(f) => (f.lines, Some(f.error)),
        };
        for line in lines {
            (ops.say)(&line);
        }
        if let Some(error) = failed {
            return Err(error);
        }
        if !ops.goes_on(began).await {
            return Ok(());
        }
    }
}

/// One pass of [`passes`].
///
/// Its lines, or, when the Store failed a part of it ([`sandcastle_core::ops::Pass::failed`]), the
/// same lines and that failure, for the command to exit non-zero (the
/// reconcile job retries it). An error of one part that is no Store's is a
/// line of stderr and fails nothing.
///
/// # Errors
///
/// When the Store failed a part of the pass.
pub async fn pass(ops: &Ops) -> Result<Vec<String>, Failed> {
    let pass = ops.reconcile("sandcastle reconcile").await;
    let mut done = pass.done;
    // boxed: the pass and the publication in one future are too large
    let (published, unlisted) = Box::pin(ops.publish_checked()).await;
    done.extend(published);
    let failed = pass.failed.or(unlisted);
    if done.is_empty() && pass.said == 0 && failed.is_none() {
        done.push(
            "nothing to do: no delivery to redeliver, no receipt to settle, no staging to recover or expire, nothing to sweep or reclaim, no reply to write"
                .into(),
        );
    }
    match failed {
        Some(error) => Err(Failed { lines: done, error }),
        None => Ok(done),
    }
}

/// The axum router of `serve`.
///
/// It is reached at the config's `public_url`,
/// which prefixes the links it answers, and signs its tokens with `key`.
/// With `link_password`, a link to full output opens only with it (HTTP
/// Basic, any user name); the router keeps only its SHA-256. GitHub's
/// deliveries are taken only signed with `webhook_secret` (none: all are
/// refused).
pub fn router(
    ops: Arc<Ops>,
    key: &[u8],
    link_password: Option<&str>,
    webhook_secret: Option<&str>,
) -> Router {
    let auth = auth::Auth::new(ops.clone(), key);
    let v1 = rest::router(ops.clone(), auth.clone());
    let tools = Tools::new(ops.clone(), &ops.settings.public_url, skills::load());
    // rmcp takes only loopback Host headers (against DNS rebinding): the
    // instance is reached at its public_url's host besides
    let config = StreamableHttpServerConfig::default();
    let public = url::Url::parse(&ops.settings.public_url).ok();
    let public = public.and_then(|u| u.host_str().map(str::to_owned));
    let hosts: Vec<_> = config.allowed_hosts.iter().cloned().chain(public).collect();
    let mcp: StreamableHttpService<Tools, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(tools.clone()),
        Arc::default(),
        config.with_allowed_hosts(hosts),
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
        .route(GITHUB_CALLBACK_PATH, get(authorize::callback))
        .route(
            "/.well-known/oauth-protected-resource",
            get(auth::protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(auth::authorization_server),
        )
        .with_state(auth)
        .nest("/v1", v1.clone())
        // a nest leaves `/v1/` out: its router answers it, unknown, behind the check
        .route_service("/v1/", v1.into_service())
        .route(
            "/logs/{name}/{seq}/{id}",
            get(output).with_state(Output {
                ops: ops.clone(),
                password: link_password.map(|p| Sha256::digest(p).into()),
            }),
        )
        .route(
            WEBHOOK_PATH,
            post(webhook::delivery).with_state(webhook::Webhook {
                secret: webhook_secret.map(Arc::from),
                ops,
            }),
        )
}

#[derive(Clone)]
struct Output {
    ops: Arc<Ops>,
    /// The SHA-256 of the link password, when the instance has one.
    password: Option<[u8; 32]>,
}

/// Whether the request may open a link: always without a link password;
/// with one, only an `Authorization: Basic` whose password (after the first
/// colon; the user name is ignored) is it, compared in constant time.
fn opens(password: Option<&[u8; 32]>, headers: &HeaderMap) -> bool {
    let Some(password) = password else {
        return true;
    };
    let given = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
        .and_then(|(_, credential)| {
            base64::engine::general_purpose::STANDARD
                .decode(credential.trim())
                .ok()
        });
    let Some(given) = given else {
        return false;
    };
    let pass = given
        .iter()
        .position(|&b| b == b':')
        .map_or(&given[..0], |colon| &given[colon + 1..]);
    Sha256::digest(pass).ct_eq(password).into()
}

/// A tool run's full output, read-only and without a bearer: the random id
/// of its link is the capability, and the link password, when set, guards it.
async fn output(
    State(Output { ops, password }): State<Output>,
    headers: HeaderMap,
    Path((name, seq, id)): Path<(String, String, String)>,
) -> Response {
    if !opens(password.as_ref(), &headers) {
        let challenge =
            HeaderValue::from_static(r#"Basic realm="Sandcastle output", charset="UTF-8""#);
        let mut response =
            (StatusCode::UNAUTHORIZED, "the link password is required\n").into_response();
        response.headers_mut().insert(WWW_AUTHENTICATE, challenge);
        return response;
    }
    match ops.output(&name, &seq, &id) {
        Ok(Some(text)) => ([(CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}
