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

/// A list's page as GitHub takes it: `per_page` (default 30, at most 100)
/// and `page` (from 1).
pub(super) fn paging(params: &Params) -> (usize, usize) {
    let number_of = |name: &str, default: usize| {
        let given = params.get(name).and_then(|v| v.parse::<usize>().ok());
        given.filter(|n| *n > 0).unwrap_or(default)
    };
    (number_of("per_page", 30).min(100), number_of("page", 1))
}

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

/// Whether the request asks for JSON (`Accept: application/json`), where a
/// stand page is HTML by default.
pub(super) fn wants_json(headers: &header::HeaderMap) -> bool {
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    accept.is_some_and(|a| a.contains("application/json"))
}

/// The form's `back` when it is a local path: no other site, and `/\` is
/// `//` to a browser.
pub(super) fn local(params: &Params) -> Option<String> {
    let back = params.get("back")?;
    let local = back.starts_with('/') && !back.starts_with("//") && !back.starts_with("/\\");
    local.then(|| back.clone())
}

/// The base URL of the fake as the request reached it (`Host`).
pub(super) fn base(headers: &header::HeaderMap) -> String {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    format!("http://{}", host.unwrap_or("127.0.0.1"))
}
