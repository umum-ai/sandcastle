//! `POST /graphql` (JSON `{query, variables}`) with an installation token
//! (else 401 `Bad credentials`): the mutations `updateRefs` (`refs`),
//! `pinIssue` and `unpinIssue` (`pins`) of GitHub's GraphQL API, one a
//! request, its input the variable `input`.

use std::sync::Arc;

use axum::{
    Json,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{
    comments::bad_credentials, pins::pin_issue, refs::update_refs, request::presented,
    tokens::Tokens,
};

/// The answer of the error `kind` (the fake's own type) on `mutation`.
pub(super) fn refused(mutation: &str, kind: &str, message: &str) -> Response {
    let error = json!({"type": kind, "message": message, "path": [mutation]});
    Json(json!({"data": {mutation: null}, "errors": [error]})).into_response()
}

pub(super) async fn graphql(
    State(tokens): State<Arc<Tokens>>,
    headers: header::HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let token = presented(&headers);
    if !tokens.valid(token) {
        return bad_credentials();
    }
    let query = body["query"].as_str().unwrap_or_default();
    let input = &body["variables"]["input"];
    if query.contains("updateRefs") {
        update_refs(&tokens, token, input)
    } else if query.contains("unpinIssue") {
        pin_issue(&tokens, token, input, false)
    } else if query.contains("pinIssue") {
        pin_issue(&tokens, token, input, true)
    } else {
        let message = "this fake serves the mutations updateRefs, pinIssue and unpinIssue alone";
        refused("updateRefs", "UNPROCESSABLE", message)
    }
}
