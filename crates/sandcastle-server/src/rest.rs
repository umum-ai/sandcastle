//! REST and MCP use the same `Ops` for the six staging operations. The REST
//! routes under `/v1` also expose config, approvals and long-lived roots.
//! The bearer check precedes routing except at `/v1/health`, even for unknown
//! paths and methods. Refusals return `{"code": …, "message": …}` with the
//! HTTP status from [`status`]. HEAD responses carry no body.
//!
//! - `POST /v1/stagings` `{"name"?, "overrides"?, "basis"?}` → handle
//!   (create; the name may be left out when a basis `owner/repo#N` is given)
//! - `GET /v1/stagings` → `{"stagings": [...]}` (list)
//! - `GET /v1/stagings/{name}` → result block (get)
//! - `DELETE /v1/stagings/{name}[?basis=owner/repo%23N]` → handle (destroy)
//! - `GET /v1/stagings/{name}/wait?seq=N[&timeout_seconds=T]` → result block
//! - `GET /v1/stagings/{name}/logs?seq=N` → events log
//! - `POST /v1/approvals/{id}` → what was approved and restarted (approvers
//!   only; never over MCP)
//! - `POST /v1/plan-sets/{id}/apply` → the plan set applied, its PR and its
//!   roots (approvers only; never over MCP)
//! - `GET /v1/roots/{owner}/{repo}/{number}` → a PR's roots: its approval,
//!   each root's state, its plan sets, Sandcastle's merge record and
//!   GitHub's view (approvers and `allow`; never over MCP)
//! - `POST /v1/root-locks/{owner}/{repo}/{root}/unlock` → what the unlock
//!   of a root released (approvers only; never over MCP)
//! - `POST /v1/stagings/{name}/unlock/{lock}` → the staging, the seq that
//!   goes on and the lock released (approvers only; never over MCP)
//! - `GET /v1/config` → `{"current": {id, commit} | null, "pending": {id,
//!   commit, link, problems} | null}` (never over MCP)
//! - `POST /v1/config/{id}` → the config made current, `{id, commit}`
//!   (approvers only; never over MCP)
//!
//! `Idempotency-Key` on create, destroy, a plan set's apply and a root's
//! unlock is the
//! command's request id; a command marked by the CLI (`Sandcastle-Surface:
//! cli`) records the surface `cli`, any other `api`.

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Extension, Json, Router,
    body::{Body, Bytes},
    extract::{
        Path, Query, Request, State,
        rejection::{BytesRejection, PathRejection, QueryRejection},
    },
    handler::Handler,
    http::{HeaderMap, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use sandcastle_core::{
    config::{Configs, CurrentConfig},
    events::StagingLogs,
    ops::{OpError, Ops, Sender, request_id},
    staging::{DestroyHandle, Handle, MAX_WAIT_SECONDS, ResultBlock, Unlock},
    store::valid_key,
};
use serde::Deserialize;

use crate::{Account, SURFACE_HEADER, Stagings, auth, links};

mod roots;

/// The HTTP status of an error code: see `docs/reference/errors.md`.
/// A code not in it answers 500.
pub fn status(code: &str) -> StatusCode {
    match code {
        "invalid_name" | "unknown_service" | "invalid_request_id" | "invalid_timeout"
        | "invalid_body" | "invalid_query" | "invalid_path" | "invalid_basis" => {
            StatusCode::BAD_REQUEST
        }
        "unauthorized" => StatusCode::UNAUTHORIZED,
        "not_approver" => StatusCode::FORBIDDEN,
        "not_found" | "unknown_route" | "unknown_approval" | "unknown_config"
        | "unknown_plan_set" => StatusCode::NOT_FOUND,
        "method_not_allowed" => StatusCode::METHOD_NOT_ALLOWED,
        "staging_limit"
        | "admission_in_progress"
        | "stale_config"
        | "void_approval"
        | "void_plan_set"
        | "nothing_to_apply"
        | "plan_set_applied"
        | "root_held"
        | "root_not_held"
        | "no_roots"
        | "root_applying"
        | "wrong_basis"
        | "already_current"
        | "no_config"
        | "approver_required"
        | "bound_elsewhere"
        | "not_waiting_on_lock"
        | "wrong_lock"
        | "stale_lock"
        | "superseded" => StatusCode::CONFLICT,
        "unresolved_ref" | "fork_pr" | "request_id_reused" | "config_problems"
        | "unknown_basis" => StatusCode::UNPROCESSABLE_ENTITY,
        "github" | "github_unavailable" => StatusCode::BAD_GATEWAY,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// The answer of a `/v1` refusal: its status and its JSON body.
pub fn refused(code: &str, message: &str) -> Response {
    refusal(code, message).into_response()
}

/// A refusal or failure of a `/v1` call.
pub struct Refusal(OpError);

impl From<OpError> for Refusal {
    fn from(e: OpError) -> Self {
        Self(e)
    }
}

fn refusal(code: &str, message: impl Into<String>) -> Refusal {
    Refusal(OpError {
        code: code.into(),
        message: message.into(),
    })
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let OpError { code, message } = self.0;
        let body = serde_json::json!({"code": code, "message": message});
        (status(&code), Json(body)).into_response()
    }
}

type Answer<T> = Result<Json<T>, Refusal>;

#[derive(Clone)]
struct Rest {
    ops: Arc<Ops>,
}

impl Rest {
    fn base(&self) -> &str {
        &self.ops.settings.public_url
    }
}

/// The routes under `/v1`: `/health`, and every other path behind the
/// bearer check (the fallback of unknown paths too).
pub fn router(ops: Arc<Ops>, auth: auth::Auth) -> Router {
    let rest = Rest { ops };
    // an approver outside `allow` still sees and approves configs and IaC,
    // reads and applies a PR's roots, and unlocks a staging's state
    let config = Router::new()
        .route("/config", get(configs))
        .route("/config/{id}", axum::routing::post(approve_config))
        .route("/approvals/{id}", axum::routing::post(approve))
        .route("/plan-sets/{id}/apply", axum::routing::post(apply))
        .route("/roots/{owner}/{repo}/{number}", get(roots::status))
        .route(
            "/root-locks/{owner}/{repo}/{root}/unlock",
            axum::routing::post(roots::unlock),
        )
        .route("/drift-plans", axum::routing::post(roots::drift_plan))
        .route(
            "/stagings/{name}/unlock/{lock}",
            axum::routing::post(unlock),
        )
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(rest.clone())
        .layer(middleware::from_fn_with_state(
            auth.clone(),
            auth::require_token_or_approver_v1,
        ));
    let guarded = Router::new()
        .route("/stagings", get(list).post(create))
        .route("/stagings/{name}", get(read).delete(destroy))
        .route("/stagings/{name}/wait", get(wait))
        .route("/stagings/{name}/logs", get(logs))
        .route("/drift-plans/{run}/{root}", get(roots::drift_output))
        .fallback(unknown_route)
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(rest)
        .layer(middleware::from_fn_with_state(
            auth.clone(),
            auth::require_token_v1,
        ));
    // a method health lacks is guarded too: the bearer check comes first
    let health_405 =
        method_not_allowed.layer(middleware::from_fn_with_state(auth, auth::require_token_v1));
    Router::new()
        .route("/health", get(health).fallback(health_405))
        .merge(config)
        .merge(guarded)
        .layer(middleware::from_fn(no_body_on_head))
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({"status": "ok", "version": env!("CARGO_PKG_VERSION")}))
}

/// HTTP forbids a body on an answer to HEAD: its status and headers alone.
async fn no_body_on_head(request: Request, next: Next) -> Response {
    let head = request.method() == Method::HEAD;
    let response = next.run(request).await;
    if head {
        Response::from_parts(response.into_parts().0, Body::empty())
    } else {
        response
    }
}

async fn unknown_route() -> Refusal {
    refusal("unknown_route", "no such route under /v1")
}

async fn method_not_allowed(method: Method) -> Refusal {
    refusal(
        "method_not_allowed",
        format!("{method} is not a method of this route"),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateBody {
    name: Option<String>,
    #[serde(default)]
    overrides: BTreeMap<String, String>,
    basis: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DestroyQuery {
    basis: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WaitQuery {
    seq: u64,
    #[serde(default = "max_wait")]
    timeout_seconds: u64,
}

const fn max_wait() -> u64 {
    MAX_WAIT_SECONDS
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LogsQuery {
    seq: u64,
}

/// The staging's name of the path: one segment, decoded, that can be a
/// Store key (any other could name no staging, and the Store refuses it).
fn name(path: Result<Path<String>, PathRejection>) -> Result<String, Refusal> {
    let Path(name) = path.map_err(|e| refusal("invalid_path", e.body_text()))?;
    if valid_key(&name) && !name.contains('/') {
        Ok(name)
    } else {
        Err(refusal(
            "invalid_path",
            format!("{name:?} is not a segment of [A-Za-z0-9._-]"),
        ))
    }
}

fn query<T>(query: Result<Query<T>, QueryRejection>) -> Result<T, Refusal> {
    query
        .map(|Query(q)| q)
        .map_err(|e| refusal("invalid_query", e.body_text()))
}

/// The command's sender: the account the bearer check put on the request,
/// the surface `cli` when the CLI marked it ([`SURFACE_HEADER`]), else `api`,
/// the `Idempotency-Key` as its request id (one header, visible ASCII).
fn sender<'a>(
    account: Option<&'a Extension<Account>>,
    headers: &'a HeaderMap,
    basis: Option<&'a str>,
) -> Result<Sender<'a>, Refusal> {
    let Some(Extension(Account(actor))) = account else {
        return Err(refusal("internal", "the request has no account"));
    };
    let mut keys = headers.get_all("idempotency-key").iter();
    let request_id = match (keys.next(), keys.next()) {
        (None, _) => None,
        (Some(key), None) => Some(key.to_str().map_err(|_| {
            refusal(
                "invalid_request_id",
                "the Idempotency-Key is not [A-Za-z0-9][A-Za-z0-9._-]{0,127}",
            )
        })?),
        _ => {
            return Err(refusal(
                "invalid_request_id",
                "the Idempotency-Key is sent more than once",
            ));
        }
    };
    let cli = headers.get(SURFACE_HEADER).is_some_and(|v| v == "cli");
    Ok(Sender {
        actor,
        surface: if cli { "cli" } else { "api" },
        request_id,
        basis,
    })
}

async fn create(
    State(rest): State<Rest>,
    account: Option<Extension<Account>>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Answer<Handle> {
    let body = body.map_err(|e| refusal("invalid_body", e.body_text()))?;
    // an object only: serde would take a JSON array as the fields in order
    let CreateBody {
        name,
        overrides,
        basis,
    } = serde_json::from_slice(&body)
        .and_then(|map: serde_json::Map<String, serde_json::Value>| {
            serde_json::from_value(map.into())
        })
        .map_err(|e| {
            refusal(
                "invalid_body",
                format!("the body is not {{\"name\": …, \"overrides\": {{…}}, \"basis\": …}}: {e}"),
            )
        })?;
    if name.is_none() && basis.is_none() {
        return Err(refusal(
            "invalid_body",
            "the body names the staging (\"name\"), or gives a basis (\"basis\") to take the name from",
        ));
    }
    let sender = sender(account.as_ref(), &headers, basis.as_deref())?;
    let created = rest.ops.create(&sender, name.as_deref(), &overrides);
    Ok(Json(created.await?))
}

async fn destroy(
    State(rest): State<Rest>,
    account: Option<Extension<Account>>,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
    q: Result<Query<DestroyQuery>, QueryRejection>,
) -> Answer<DestroyHandle> {
    let (name, q) = (name(path)?, query(q)?);
    let sender = sender(account.as_ref(), &headers, q.basis.as_deref())?;
    Ok(Json(rest.ops.destroy(&sender, &name).await?))
}

async fn list(State(rest): State<Rest>) -> Answer<Stagings> {
    let stagings = rest.ops.list()?;
    Ok(Json(Stagings { stagings }))
}

async fn read(
    State(rest): State<Rest>,
    path: Result<Path<String>, PathRejection>,
) -> Answer<ResultBlock> {
    let result = rest.ops.get(&name(path)?)?;
    Ok(Json(links::result(rest.base(), result)))
}

async fn wait(
    State(rest): State<Rest>,
    path: Result<Path<String>, PathRejection>,
    q: Result<Query<WaitQuery>, QueryRejection>,
) -> Answer<ResultBlock> {
    let (name, q) = (name(path)?, query(q)?);
    let result = rest.ops.wait(&name, q.seq, q.timeout_seconds).await?;
    Ok(Json(links::result(rest.base(), result)))
}

async fn logs(
    State(rest): State<Rest>,
    path: Result<Path<String>, PathRejection>,
    q: Result<Query<LogsQuery>, QueryRejection>,
) -> Answer<StagingLogs> {
    let (name, q) = (name(path)?, query(q)?);
    let logs = rest.ops.logs(&name, q.seq)?;
    Ok(Json(links::logs(rest.base(), logs)))
}

/// Approves a pending manifest as the account of the request; its body,
/// if any, is ignored.
async fn approve(
    State(rest): State<Rest>,
    account: Option<Extension<Account>>,
    path: Result<Path<String>, PathRejection>,
) -> Answer<sandcastle_core::ops::Approval> {
    let Some(Extension(Account(actor))) = account else {
        return Err(refusal("internal", "the request has no account"));
    };
    let Path(id) = path.map_err(|e| refusal("invalid_path", e.body_text()))?;
    Ok(Json(rest.ops.approve(&actor, &id).await?))
}

/// Applies a PR's plan set as the account of the request (approvers only),
/// the `Idempotency-Key` its request id: the set, its PR and its roots.
async fn apply(
    State(rest): State<Rest>,
    account: Option<Extension<Account>>,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
) -> Answer<sandcastle_core::roots::PlanSetApplied> {
    let sender = sender(account.as_ref(), &headers, None)?;
    let Path(id) = path.map_err(|e| refusal("invalid_path", e.body_text()))?;
    let request = format!("{}-{}", sender.surface, request_id(&sender)?);
    let applied = rest.ops.apply_set(sender.actor, &id, None, &request);
    Ok(Json(applied.await?))
}

/// Releases the lock a staging waits on as the account of the request; its
/// body, if any, is ignored.
async fn unlock(
    State(rest): State<Rest>,
    account: Option<Extension<Account>>,
    path: Result<Path<(String, String)>, PathRejection>,
) -> Answer<Unlock> {
    let Some(Extension(Account(actor))) = account else {
        return Err(refusal("internal", "the request has no account"));
    };
    let Path((name, lock)) = path.map_err(|e| refusal("invalid_path", e.body_text()))?;
    Ok(Json(rest.ops.unlock(&actor, &name, &lock).await?))
}

/// The current and the pending config, for any authenticated caller.
async fn configs(State(rest): State<Rest>) -> Answer<Configs> {
    Ok(Json(rest.ops.configs()?))
}

/// Approves the pending config `id` as the account of the request; its
/// body, if any, is ignored.
async fn approve_config(
    State(rest): State<Rest>,
    account: Option<Extension<Account>>,
    path: Result<Path<String>, PathRejection>,
) -> Answer<CurrentConfig> {
    let Some(Extension(Account(actor))) = account else {
        return Err(refusal("internal", "the request has no account"));
    };
    let Path(id) = path.map_err(|e| refusal("invalid_path", e.body_text()))?;
    Ok(Json(rest.ops.approve_config(&actor, &id).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    /// Check both directions, including a new arm added to the status map.
    #[test]
    fn the_handbook_lists_each_rest_code_with_its_http_status() {
        use std::collections::BTreeSet;
        let source = include_str!("rest.rs");
        let arms = source
            .split_once("match code {")
            .unwrap()
            .1
            .split_once("_ =>")
            .unwrap()
            .0;
        let expected: BTreeSet<_> = arms
            .split('"')
            .skip(1)
            .step_by(2)
            .chain(["internal"])
            .collect();
        let mut listed = BTreeSet::new();
        let table = include_str!("../../../docs/reference/errors.md");
        for line in table.lines().filter_map(|l| l.strip_prefix("| `")) {
            let (code, rest) = line.split_once("` | ").unwrap();
            let (http, remedy) = rest.split_once(" | ").unwrap();
            assert!(listed.insert(code), "duplicate error {code}");
            assert_eq!(http, status(code).as_str(), "{code}");
            assert!(!remedy.trim_end_matches('|').trim().is_empty(), "{code}");
        }
        assert_eq!(listed, expected);
    }

    #[tokio::test]
    async fn a_code_missing_from_the_table_answers_500_in_the_same_shape() {
        let response = refusal("brand_new_code", "something new").into_response();
        assert_eq!(response.status(), 500);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"code": "brand_new_code", "message": "something new"})
        );
    }
}
