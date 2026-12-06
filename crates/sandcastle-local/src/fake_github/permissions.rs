//! The collaborator permission of the demo accounts and bots on the issues'
//! repository.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path as UrlPath, State},
    http::header,
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{
    BOT_LOGIN, BOTS, ISSUE_REPO,
    comments::{Comments, bad_credentials},
    issues::account,
    request::{RepoRef, not_found},
};

/// Each demo account's permission on [`ISSUE_REPO`].
///
/// Each demo account's permission on [`ISSUE_REPO`], as GitHub's
/// collaborator permission names it (`admin`, `write`, `read` or `none`):
/// demo-reader reads only; demo-outsider may write, so only `allow` keeps it
/// out. Sandcastle's bot is no collaborator.
pub const ISSUE_REPO_PERMISSIONS: [(&str, &str); 4] = [
    ("demo-agent", "write"),
    ("demo-outsider", "write"),
    ("demo-approver", "admin"),
    ("demo-reader", "read"),
];

/// `GET /repos/{owner}/{repo}/collaborators/{username}/permission`: the
/// permission of a login on [`ISSUE_REPO`], for any token the fake knows.
pub(super) async fn permission(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, login)): RepoRef,
) -> Response {
    if comments.author(&headers).is_none() {
        return bad_credentials();
    }
    let bot = login == BOT_LOGIN || BOTS.iter().any(|(b, _)| *b == login);
    let known = ISSUE_REPO_PERMISSIONS.iter().find(|(l, _)| *l == login);
    let permission = match known {
        Some((_, permission)) => permission,
        None if bot => "none",
        None => return not_found("Not Found"),
    };
    if format!("{owner}/{repo}") != ISSUE_REPO {
        return not_found("Not Found");
    }
    let user = account(&login);
    Json(json!({"permission": permission, "role_name": permission, "user": user})).into_response()
}
