//! The issues' comments: created, listed in pages and edited over the REST
//! API, in memory.

use std::sync::{Arc, Mutex};

use axum::{
    Json,
    extract::{Path as UrlPath, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{
    BOT_LOGIN, Installation,
    issues::{account, issue_title, page_path},
    request::{Params, RepoRef, base, not_found, presented},
    states::States,
    tokens::Tokens,
};

/// The issues' comments, in memory, and the deliveries of their events.
pub(super) struct Comments {
    pub(super) clock: Arc<dyn sandcastle_core::clock::Clock>,
    pub(super) installation: Option<Installation>,
    pub(super) tokens: Arc<Tokens>,
    /// Every comment, in the order created.
    pub(super) posted: Mutex<Vec<Comment>>,
    /// The next comment's id. Ids start at the start's Unix time in
    /// milliseconds (or the kept state's next one), so
    /// a restarted fake never gives an id again (a receipt's request id).
    pub(super) next_id: std::sync::atomic::AtomicU64,
    /// Whether the installation's token's comment writes are refused (503).
    pub(super) writes_refused: std::sync::atomic::AtomicBool,
    /// Each comment's last delivery, the exact bytes sent.
    pub(super) deliveries: Mutex<std::collections::HashMap<u64, String>>,
    /// The App's delivery log, and what sends to the webhook.
    pub(super) log: Arc<super::hook_log::HookLog>,
    /// The state of the issues and PRs, shared with the main routes.
    pub(super) states: Arc<States>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Comment {
    pub(super) id: u64,
    /// The repository (`owner/name`) of the issue or PR it is on.
    pub(super) repo: String,
    /// Its number in that repository: a comment is found by both.
    pub(super) number: u64,
    pub(super) login: String,
    pub(super) body: String,
    pub(super) created_at: String,
    pub(super) updated_at: String,
}

pub(super) fn comment_json(states: &States, base: &str, c: &Comment) -> serde_json::Value {
    json!({
        "id": c.id,
        "node_id": format!("IC_{}", c.id),
        "url": format!("{base}/repos/{}/issues/comments/{}", c.repo, c.id),
        "html_url": format!("{base}{}#issuecomment-{}", page_path(states, &c.repo, c.number), c.id),
        "issue_url": format!("{base}/repos/{}/issues/{}", c.repo, c.number),
        "body": c.body,
        "user": account(&c.login),
        "created_at": c.created_at,
        "updated_at": c.updated_at,
    })
}

impl Comments {
    /// The author of a comment written with the request's token: a demo
    /// account's or bot's, or a live installation token's (the bot).
    /// shortcut: the user tokens the authorization issues (`ghu_`) write no
    /// comments.
    pub(super) fn author(&self, headers: &header::HeaderMap) -> Option<String> {
        let token = presented(headers);
        if self.tokens.valid(token) {
            return Some(BOT_LOGIN.into());
        }
        self.tokens.oauth.login_of(token)
    }

    pub(super) fn refused(&self) -> bool {
        self.writes_refused
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether `login`, the bot of the installation, is refused its writes.
    fn refuses(&self, login: &str) -> bool {
        login == BOT_LOGIN && self.refused()
    }

    /// The clock's time, to the second, as GitHub shows it.
    pub(super) fn now(&self) -> String {
        let since = self.clock.now();
        sandcastle_core::staging::rfc3339(std::time::Duration::from_secs(since.as_secs()))
    }

    /// Creates a comment, at the clock's time or (the issue page's form)
    /// at `created_at`, a second since the epoch.
    pub(super) fn create(
        &self,
        base: &str,
        (repo, number): (&str, u64),
        login: &str,
        body: &str,
        created_at: Option<u64>,
    ) -> Comment {
        let at = created_at.map_or_else(
            || self.now(),
            |s| sandcastle_core::staging::rfc3339(std::time::Duration::from_secs(s)),
        );
        let comment = Comment {
            id: self
                .next_id
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst),
            repo: repo.into(),
            number,
            login: login.into(),
            body: body.into(),
            created_at: at.clone(),
            updated_at: at,
        };
        self.posted.lock().unwrap().push(comment.clone());
        self.deliver(base, "created", &comment, login, None);
        comment
    }
}

/// GitHub's limit on a comment's body, in characters: a longer one is
/// refused 422 and not stored, so that a delivery (an edit's carries the
/// old body too) stays well within what serve takes.
pub const MAX_COMMENT_CHARS: usize = 65536;

pub(super) fn too_long(body: &str) -> bool {
    body.chars().count() > MAX_COMMENT_CHARS
}

/// The body of a comment request, `{"body": …}`, or GitHub's 422 (none, or
/// one over [`MAX_COMMENT_CHARS`]).
/// The `body` of a comment's JSON request. As GitHub, the request is read as
/// JSON whatever its `Content-Type` (curl's `-d` sends a form's).
fn comment_body(request: &[u8]) -> Result<String, Response> {
    let refused = |message: serde_json::Value| {
        Err((StatusCode::UNPROCESSABLE_ENTITY, Json(message)).into_response())
    };
    let Ok(request) = serde_json::from_slice::<serde_json::Value>(request) else {
        let message = json!({"message": "Problems parsing JSON"});
        return Err((StatusCode::BAD_REQUEST, Json(message)).into_response());
    };
    match request.get("body").and_then(|b| b.as_str()) {
        Some(body) if too_long(body) => refused(json!({
            "message": "Validation Failed",
            "errors": [{
                "resource": "IssueComment",
                "code": "unprocessable",
                "field": "data",
                "message": format!("Body is too long (maximum is {MAX_COMMENT_CHARS} characters)"),
            }],
        })),
        Some(body) => Ok(body.to_owned()),
        None => refused(json!({"message": "Invalid request.\n\n\"body\" wasn't supplied."})),
    }
}

pub(super) fn bad_credentials() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"message": "Bad credentials"})),
    )
        .into_response()
}

pub(super) fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"message": "Service Unavailable"})),
    )
        .into_response()
}

/// `POST /repos/{owner}/{repo}/issues/{number}/comments`.
pub(super) async fn create_comment(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, number)): RepoRef,
    request: axum::body::Bytes,
) -> Response {
    let Some(login) = comments.author(&headers) else {
        return bad_credentials();
    };
    if comments.refuses(&login) {
        return unavailable();
    }
    let Some((number, _)) = issue_title(&comments.states, &owner, &repo, &number) else {
        return not_found("Not Found");
    };
    let body = match comment_body(&request) {
        Ok(body) => body,
        Err(refusal) => return refusal,
    };
    let base = base(&headers);
    let comment = comments.create(
        &base,
        (&format!("{owner}/{repo}"), number),
        &login,
        &body,
        None,
    );
    (
        StatusCode::CREATED,
        Json(comment_json(&comments.states, &base, &comment)),
    )
        .into_response()
}

/// `GET /repos/{owner}/{repo}/issues/{number}/comments`: a page of them,
/// oldest first (`per_page`, default 30, at most 100; `page` from 1).
pub(super) async fn list_comments(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, number)): RepoRef,
    Query(params): Query<Params>,
) -> Response {
    let number_of = |name: &str, default: usize| {
        let given = params.get(name).and_then(|v| v.parse::<usize>().ok());
        given.filter(|n| *n > 0).unwrap_or(default)
    };
    let (per_page, page) = (number_of("per_page", 30).min(100), number_of("page", 1));
    let Some((number, _)) = issue_title(&comments.states, &owner, &repo, &number) else {
        return not_found("Not Found");
    };
    let base = base(&headers);
    let all = comments.posted.lock().unwrap();
    let listed: Vec<_> = all
        .iter()
        .filter(|c| c.repo == format!("{owner}/{repo}") && c.number == number)
        .skip((page - 1).saturating_mul(per_page))
        .take(per_page)
        .map(|c| comment_json(&comments.states, &base, c))
        .collect();
    drop(all);
    Json(listed).into_response()
}

/// `PATCH /repos/{owner}/{repo}/issues/comments/{comment_id}`. shortcut:
/// only its author edits a comment (403 for anyone else), where GitHub lets
/// collaborators with write access edit others' too.
pub(super) async fn edit_comment(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, id)): RepoRef,
    request: axum::body::Bytes,
) -> Response {
    let Some(login) = comments.author(&headers) else {
        return bad_credentials();
    };
    if comments.refuses(&login) {
        return unavailable();
    }
    let body = match comment_body(&request) {
        Ok(body) => body,
        Err(refusal) => return refusal,
    };
    let edited = {
        let mut all = comments.posted.lock().unwrap();
        let found = all
            .iter_mut()
            .find(|c| c.repo == format!("{owner}/{repo}") && Some(c.id) == id.parse().ok());
        let Some(comment) = found else {
            return not_found("Not Found");
        };
        if comment.login != login {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"message": "Resource not accessible by personal access token"})),
            )
                .into_response();
        }
        let from = std::mem::replace(&mut comment.body, body);
        comment.updated_at = comments.now();
        let edited = (comment.clone(), from);
        drop(all);
        edited
    };
    let base = base(&headers);
    comments.deliver(&base, "edited", &edited.0, &login, Some(&edited.1));
    Json(comment_json(&comments.states, &base, &edited.0)).into_response()
}
