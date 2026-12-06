//! GitHub's webhook endpoint, [`WEBHOOK_PATH`] (PRD §6.5, §11.2): a delivery
//! is taken only when its `X-Hub-Signature-256` verifies over the exact
//! bytes received under the instance's webhook secret; a missing or wrong
//! signature, or an instance without a secret, is refused with 401
//! `{"code": "unauthorized", "message": …}` and nothing is recorded.
//!
//! The stub of this first step: a taken delivery is answered 204 and does
//! nothing else; commands by comment come behind it.

use std::sync::Arc;

use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use sandcastle_core::webhook::{SIGNATURE_HEADER, verifies};

/// The path GitHub (the stand's fake) delivers webhooks to, under the
/// instance's `public_url`.
pub const WEBHOOK_PATH: &str = "/github/webhook";

/// The webhook secret, when the instance has one.
#[derive(Clone)]
pub(crate) struct Webhook {
    pub(crate) secret: Option<Arc<str>>,
}

pub(crate) async fn delivery(
    State(hook): State<Webhook>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let signed = headers.get(SIGNATURE_HEADER).and_then(|v| v.to_str().ok());
    let verified = match (&hook.secret, signed) {
        (Some(secret), Some(signed)) => verifies(secret.as_bytes(), &body, signed),
        _ => false,
    };
    if !verified {
        let body = serde_json::json!({
            "code": "unauthorized",
            "message": "the delivery's X-Hub-Signature-256 is missing or does not verify",
        });
        return (StatusCode::UNAUTHORIZED, Json(body)).into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}
