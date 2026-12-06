//! What the routes read of a request, and the 404 they answer.

use std::collections::HashMap;

use axum::{
    Json,
    extract::Path as UrlPath,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

pub(super) type Params = HashMap<String, String>;

pub(super) type Repo = UrlPath<(String, String)>;
pub(super) type RepoRef = UrlPath<(String, String, String)>;

pub(super) fn not_found(message: &str) -> Response {
    (StatusCode::NOT_FOUND, Json(json!({"message": message}))).into_response()
}

/// The token of `Authorization: Bearer <token>` (or `token <token>`).
pub(super) fn presented(headers: &header::HeaderMap) -> &str {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("token "))
        })
        .unwrap_or_default()
}

/// The base URL of the fake as the request reached it (`Host`).
pub(super) fn base(headers: &header::HeaderMap) -> String {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    format!("http://{}", host.unwrap_or("127.0.0.1"))
}
