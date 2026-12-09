//! The pull requests created (`POST /repos/{owner}/{repo}/pulls`) and
//! pushed to (`POST /_stand/repos/…/pulls/{number}/push`), and their
//! `pull_request` deliveries.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path as UrlPath, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{
    Pull, USERS,
    app::installation_of,
    comments::{Comments, bad_credentials},
    deliveries::repository,
    issues::account,
    pulls::{pull_json, pull_of, repo_id},
    request::{Repo, RepoRef, base, not_found},
};

impl Comments {
    /// Delivers the `pull_request` event `action` of `pull` by `sender`, as
    /// GitHub does: the PR as `GET …/pulls/{number}` shows it now, and for
    /// `synchronize` the heads `before` and `after` the push.
    fn deliver_pull(
        &self,
        base: &str,
        action: &str,
        pull: &Pull,
        sender: &str,
        moved: Option<(&str, &str)>,
    ) {
        if self.installation.is_none() {
            return;
        }
        let Some(shown) = pull_json(&self.tokens.repos, base, pull) else {
            return;
        };
        let installation = installation_of(pull.repo);
        let node_id = format!("023:IntegrationInstallation{installation}");
        let node_id = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, node_id);
        let mut payload = json!({
            "action": action,
            "number": pull.number,
            "pull_request": shown,
            "repository": repository(base, pull.repo, repo_id(pull.repo).into()),
            "sender": account(sender),
            "installation": {"id": installation, "node_id": node_id},
        });
        if let Some((before, after)) = moved {
            payload["before"] = before.into();
            payload["after"] = after.into();
        }
        let about = format!("pull_request {action} of {}#{}", pull.repo, pull.number);
        self.send_event(("pull_request", action), &payload, about);
    }
}

/// GitHub's 422 for a pull request it does not create.
fn invalid(error: &Value) -> Response {
    let message = json!({"message": "Validation Failed", "errors": [error]});
    (StatusCode::UNPROCESSABLE_ENTITY, Json(message)).into_response()
}

/// `POST /repos/{owner}/{repo}/pulls` (`{title, head, base, body?}`, `head`
/// a branch, or `owner:branch` of the same owner): 201 and the PR as `GET
/// …/pulls/{number}` shows it, open, numbered above every issue and PR of
/// the repository, its `pull_request` `opened` delivered; 422 when `head` or
/// `base` is no branch of the repository, they are the same, or an open PR
/// from `head` into `base` exists; 401 as a comment's write.
pub(super) async fn create_pull(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo)): Repo,
    request: axum::body::Bytes,
) -> Response {
    let Some(login) = comments.author(&headers) else {
        return bad_credentials();
    };
    let repos = &comments.tokens.repos;
    let full_name = format!("{owner}/{repo}");
    if !repos.by_name.contains_key(&full_name) {
        return not_found("Not Found");
    }
    let Ok(asked) = serde_json::from_slice::<Value>(&request) else {
        let message = json!({"message": "Problems parsing JSON"});
        return (StatusCode::BAD_REQUEST, Json(message)).into_response();
    };
    let field = |name: &str| asked[name].as_str();
    for name in ["title", "head", "base"] {
        if field(name).is_none() {
            return invalid(
                &json!({"resource": "PullRequest", "code": "missing_field", "field": name}),
            );
        }
    }
    let (title, head, into) = (field("title"), field("head"), field("base"));
    let (title, head, into) = (
        title.unwrap_or_default(),
        head.unwrap_or_default(),
        into.unwrap_or_default(),
    );
    let head = head.strip_prefix(&format!("{owner}:")).unwrap_or(head);
    for (name, branch) in [("head", head), ("base", into)] {
        if repos.branch(&full_name, branch).is_none() {
            return invalid(&json!({"resource": "PullRequest", "code": "invalid", "field": name}));
        }
    }
    if head == into {
        let message = format!("No commits between {into} and {head}");
        return invalid(&json!({"resource": "PullRequest", "code": "custom", "message": message}));
    }
    let open = |p: &Pull| {
        let current = repos.states.current(p.repo, p.number);
        current.is_some_and(|s| s.open)
    };
    let exists = (repos.states.pulls().into_iter())
        .filter(|p| p.repo == full_name && p.fork.is_none() && p.head == head)
        .any(|p| open(p) && repos.pull_base(p) == into);
    if exists {
        let message = format!("A pull request already exists for {owner}:{head}.");
        return invalid(&json!({"resource": "PullRequest", "code": "custom", "message": message}));
    }
    let body = field("body").unwrap_or_default();
    let pull = repos.states.create(&full_name, (title, body), (head, into));
    let base = base(&headers);
    let Some(shown) = pull_json(repos, &base, pull) else {
        return not_found("Not Found");
    };
    comments.deliver_pull(&base, "opened", pull, &login, None);
    (StatusCode::CREATED, Json(shown)).into_response()
}

/// `POST /_stand/repos/{owner}/{repo}/pulls/{number}/push`: a new commit on
/// the same-repository PR's head branch, its `pull_request` `synchronize`
/// delivered, sent by the PR's author.
pub(super) async fn push(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, number)): RepoRef,
) -> Response {
    let repos = &comments.tokens.repos;
    let Some(pull) = pull_of(repos, &owner, &repo, &number) else {
        return not_found("Not Found");
    };
    if pull.fork.is_some() {
        let message = format!(
            "#{} is a fork's pull request: its head is not here",
            pull.number
        );
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"message": message})),
        )
            .into_response();
    }
    let before = repos.pull_head(pull).map(|b| b.sha);
    match before.zip(repos.push(pull)) {
        Some((before, (sha, greeting))) => {
            let moved = Some((before.as_str(), sha.as_str()));
            comments.deliver_pull(&base(&headers), "synchronize", pull, USERS[0].0, moved);
            Json(json!({
                "number": pull.number,
                "ref": pull.head,
                "sha": sha,
                "greeting": greeting.trim_end(),
            }))
            .into_response()
        }
        None => not_found("Branch not found"),
    }
}
