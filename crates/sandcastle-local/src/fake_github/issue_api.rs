//! Issues over the REST API, each shaped as `GET …/issues/{number}` shows
//! it (`issues`), written with a token as a comment's (else 401 `Bad
//! credentials`):
//!
//! - `POST /repos/{owner}/{repo}/issues` (JSON `{title, body?}`) → 201 and
//!   the issue: open, by the token's account ([`BOT_LOGIN`](super::BOT_LOGIN)
//!   for an installation token), numbered above every issue and PR of the
//!   repository; 422 without a title or for a body too long
//! - `PATCH /repos/{owner}/{repo}/issues/{number}` (JSON `{title?, body?,
//!   state?}`, `state` `open` or `closed`) → the issue as edited; 422 for
//!   another value, 404 for no such issue; 501 for a PR's number, which
//!   this fake does not edit
//! - `GET /repos/{owner}/{repo}/issues?state=open|closed|all` (default
//!   `open`; paged) → the repository's issues and PRs (these with their
//!   `pull_request`) in that state, newest first; 422 for another `state`
//! - `POST /_stand/issues/drop-next` (no body) → `{drop_next: true}`: the
//!   next issue opened or edited is, then is answered 502, as an answer lost
//!   on its way
//!
//! The App delivers no event of these: it takes no `issues` event.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path as UrlPath, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{
    Repos,
    comments::{Comments, bad_credentials, too_long},
    issues::issue_json,
    request::{Params, Repo, RepoRef, base, invalid, not_found, paged, paging, parsed},
    states::Status,
};

/// GitHub's 422 for the field `field` of an issue.
fn refused(field: &str, code: &str) -> Response {
    invalid(&json!({"resource": "Issue", "code": code, "field": field}))
}

/// The answer of a write done whose own was lost on its way.
fn lost_answer() -> Response {
    let lost = json!({"message": "Bad Gateway"});
    (StatusCode::BAD_GATEWAY, Json(lost)).into_response()
}

/// The text of the field `name` of `asked`, if it is there: a `null` is an
/// empty one; or its refusal.
fn text(asked: &Value, name: &str) -> Result<Option<String>, Response> {
    match asked.get(name) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(String::new())),
        Some(Value::String(text)) if !too_long(text) => Ok(Some(text.clone())),
        Some(_) => Err(refused(name, "invalid")),
    }
}

/// `POST /repos/{owner}/{repo}/issues`.
pub(super) async fn create(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo)): Repo,
    request: axum::body::Bytes,
) -> Response {
    let Some(login) = comments.author(&headers) else {
        return bad_credentials();
    };
    let repo = format!("{owner}/{repo}");
    if !comments.tokens.repos.by_name.contains_key(&repo) {
        return not_found("Not Found");
    }
    let asked = parsed(&request).and_then(|asked| {
        let title = text(&asked, "title")?.filter(|t| !t.is_empty());
        let title = title.ok_or_else(|| refused("title", "missing_field"))?;
        Ok((title, text(&asked, "body")?.unwrap_or_default()))
    });
    let (title, body) = match asked {
        Ok(asked) => asked,
        Err(refusal) => return refusal,
    };
    let (issue, lost) = (comments.states).open_issue(&repo, (&title, &body), &login);
    if lost {
        return lost_answer();
    }
    let shown = issue_json(&comments.states, &base(&headers), &repo, issue.number);
    (StatusCode::CREATED, Json(shown)).into_response()
}

/// `PATCH /repos/{owner}/{repo}/issues/{number}`. shortcut: any account the
/// fake knows edits any issue, where GitHub asks its author or triage access.
pub(super) async fn edit(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, number)): RepoRef,
    request: axum::body::Bytes,
) -> Response {
    if comments.author(&headers).is_none() {
        return bad_credentials();
    }
    let states = &comments.states;
    let repo = format!("{owner}/{repo}");
    let number = number.parse().unwrap_or_default();
    if states.pull(&repo, number).is_some() {
        let message = Json(json!({"message": "this fake edits no pull request"}));
        return (StatusCode::NOT_IMPLEMENTED, message).into_response();
    }
    let Some(mut issue) = states.issue(&repo, number) else {
        return not_found("Not Found");
    };
    let asked = parsed(&request).and_then(|asked| {
        let open = match asked.get("state").map(Value::as_str) {
            None => None,
            Some(Some("open")) => Some(true),
            Some(Some("closed")) => Some(false),
            Some(_) => return Err(refused("state", "invalid")),
        };
        let title = text(&asked, "title")?;
        if title.as_ref().is_some_and(String::is_empty) {
            return Err(refused("title", "missing_field"));
        }
        Ok((title, text(&asked, "body")?, open))
    });
    let (title, body, open) = match asked {
        Ok(asked) => asked,
        Err(refusal) => return refusal,
    };
    issue.title = title.unwrap_or(issue.title);
    issue.body = body.unwrap_or(issue.body);
    let lost = states.edit_issue(issue);
    if let Some(open) = open {
        states.change(&repo, number, |s| Ok(Status { open, ..s }));
    }
    if lost {
        return lost_answer();
    }
    Json(issue_json(states, &base(&headers), &repo, number)).into_response()
}

/// `GET /repos/{owner}/{repo}/issues`.
pub(super) async fn list(
    State(repos): State<Arc<Repos>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo)): Repo,
    Query(params): Query<Params>,
) -> Response {
    let repo = format!("{owner}/{repo}");
    if !repos.by_name.contains_key(&repo) {
        return not_found("Not Found");
    }
    let state = params.get("state").map_or("open", String::as_str);
    if !["open", "closed", "all"].contains(&state) {
        return refused("state", "invalid");
    }
    let states = &repos.states;
    let pulls = states.pulls().into_iter().filter(|p| p.repo == repo);
    let issues = states.issues(&repo).into_iter().map(|i| i.number);
    let mut numbers: Vec<u64> = (issues.chain(pulls.map(|p| p.number)))
        .filter(|n| {
            let current = states.current(&repo, *n);
            current.is_some_and(|s| state == "all" || s.state() == state)
        })
        .collect();
    numbers.sort_unstable_by(|a, b| b.cmp(a));
    let (per_page, page) = paging(&params);
    let base = base(&headers);
    let listed: Vec<Value> = (numbers.iter())
        .skip((page - 1).saturating_mul(per_page))
        .take(per_page)
        .filter_map(|n| issue_json(states, &base, &repo, *n))
        .collect();
    let url = format!("{base}/repos/{repo}/issues?state={state}&");
    paged(&listed, &url, (per_page, page), numbers.len())
}

/// `POST /_stand/issues/drop-next`.
pub(super) async fn drop_next(State(repos): State<Arc<Repos>>) -> Response {
    repos.states.drop_next_issue();
    Json(json!({"drop_next": true})).into_response()
}
