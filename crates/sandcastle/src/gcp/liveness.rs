//! `serve`'s liveness on Cloud Run, where its CPU is frozen between
//! requests: [`Process::keep`] renews nothing meanwhile, so each request
//! renews the process's record before its handler takes any claim.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};
use sandcastle_gcp::process::Process;

/// The layer of `serve`'s router: [`Process::awake`], then the request; a
/// record that cannot be renewed answers 503 and runs nothing (a claim
/// taken then could outlive the record that makes it this process's).
pub async fn awake(State(process): State<Arc<Process>>, request: Request, next: Next) -> Response {
    if let Err(e) = process.awake() {
        let message = format!("renewing the record of {}: {e}", process.id());
        let body = serde_json::json!({"code": "internal", "message": message});
        return (StatusCode::SERVICE_UNAVAILABLE, Json(body)).into_response();
    }
    next.run(request).await
}
