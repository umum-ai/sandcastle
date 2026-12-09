//! Issues pinned and unpinned, at most three a repository:
//!
//! - by GitHub's GraphQL `pinIssue` and `unpinIssue` (`{issueId}`, an
//!   issue's `node_id`) → `{data: {pinIssue: {clientMutationId, issue:
//!   {number}}}}`; an issue pinned already (or not pinned) stays so. Their
//!   errors are shaped as `updateRefs`' (`refs`): `NOT_FOUND` for an
//!   unknown id (a PR's too), `FORBIDDEN` for a token whose permissions or
//!   repositories lack `issues: write` there, `UNPROCESSABLE` for a fourth
//!   issue
//! - by a person: `POST /_stand/repos/{owner}/{repo}/issues/{number}/pin`
//!   and `…/unpin` (no body) → `{number, pinned}`; 404 for no such issue,
//!   422 `{message}` for a fourth

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path as UrlPath, State},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{
    Repos,
    git::unprocessable,
    graphql::refused,
    issues::node_id,
    request::{RepoRef, not_found},
    tokens::Tokens,
};

const FULL: &str = "a repository pins at most three issues";

/// The mutation `pinIssue` (`pin`) or `unpinIssue` of `input`, asked with
/// the live installation token `token`.
pub(super) fn pin_issue(tokens: &Tokens, token: &str, input: &Value, pin: bool) -> Response {
    let mutation = if pin { "pinIssue" } else { "unpinIssue" };
    let id = input["issueId"].as_str().unwrap_or_default();
    let states = &tokens.repos.states;
    let mut issues = (tokens.repos.by_name.keys()).flat_map(|repo| states.issues(repo));
    let Some(issue) = issues.find(|i| node_id(&i.repo, i.number) == id) else {
        let message = format!("Could not resolve to a node with the global id of '{id}'");
        return refused(mutation, "NOT_FOUND", &message);
    };
    if tokens.may_write(token, &issue.repo, "issues") != Some(true) {
        let message = "Resource not accessible by integration";
        return refused(mutation, "FORBIDDEN", message);
    }
    if !pin {
        states.unpin(&issue.repo, issue.number);
    } else if !states.pin(&issue.repo, issue.number) {
        return refused(mutation, "UNPROCESSABLE", FULL);
    }
    let done = json!({
        "clientMutationId": input["clientMutationId"],
        "issue": {"number": issue.number},
    });
    Json(json!({"data": {mutation: done}})).into_response()
}

/// `POST /_stand/repos/{owner}/{repo}/issues/{number}/pin`.
pub(super) async fn pin(State(repos): State<Arc<Repos>>, path: RepoRef) -> Response {
    by_hand(&repos, path, true)
}

/// `POST /_stand/repos/{owner}/{repo}/issues/{number}/unpin`.
pub(super) async fn unpin(State(repos): State<Arc<Repos>>, path: RepoRef) -> Response {
    by_hand(&repos, path, false)
}

fn by_hand(repos: &Repos, UrlPath((owner, repo, number)): RepoRef, pin: bool) -> Response {
    let repo = format!("{owner}/{repo}");
    let issue = number
        .parse()
        .ok()
        .and_then(|n| repos.states.issue(&repo, n));
    let Some(issue) = issue else {
        return not_found("Not Found");
    };
    if !pin {
        repos.states.unpin(&repo, issue.number);
    } else if !repos.states.pin(&repo, issue.number) {
        return unprocessable(FULL);
    }
    Json(json!({"number": issue.number, "pinned": pin})).into_response()
}
