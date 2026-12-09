//! `POST /_stand/repos/{owner}/{repo}/pulls/{number}/merge`: a person merges
//! an open PR → `{number, state: "closed", merged: true}`, its
//! `pull_request` `closed` delivered; 404 for no such PR (an issue's number
//! too), 422 `{message}` for one not open.
//!
//! The merge puts one commit on the base, the PR's `merge_commit_sha`: the
//! tree of its test merge. `merge_method` (a form's or JSON's field) says
//! which: `merge`, the default, a merge commit, its parents the base's tip
//! before it and the head; `squash` one whose only parent is that tip, so
//! that the base does not contain the head. 422 for another value or a PR
//! that does not merge. A fake that keeps a state keeps no such commit: its
//! `merge` marks the PR merged alone, its base where it is and its
//! `merge_commit_sha` null as a fixture's, and a squash is refused 501.

use std::sync::Arc;

use axum::{
    Form, Json,
    extract::{FromRequest, Path as UrlPath, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{
    Pull, Repos, USERS,
    comments::Comments,
    git::unprocessable,
    pull_files::served_head,
    pulls::pull_of,
    request::{Params, RepoRef, base, not_found},
};

/// The `merge_method` a request's JSON or form names, if any.
async fn method(request: Request) -> Result<Option<String>, Response> {
    let kind = request.headers().get(header::CONTENT_TYPE).cloned();
    let Some(kind) = kind else {
        return Ok(None);
    };
    if kind.as_bytes().starts_with(b"application/json") {
        let body = Json::<Value>::from_request(request, &()).await;
        let Json(body) = body.map_err(IntoResponse::into_response)?;
        return Ok(body["merge_method"].as_str().map(str::to_owned));
    }
    let form = Form::<Params>::from_request(request, &()).await;
    let Form(mut form) = form.map_err(IntoResponse::into_response)?;
    Ok(form.remove("merge_method"))
}

impl Repos {
    /// Merges the open PR `pull` onto its base branch by a commit of its
    /// own: `false` when it does not merge.
    fn merge(&self, pull: &Pull, squash: bool) -> bool {
        let head = served_head(self, pull);
        let (Some(commit), Some((_, head))) = (self.merge_of(pull, squash), head) else {
            return false;
        };
        self.mark_merged(pull, head, self.compare_base(pull), &commit.sha);
        self.set_tip(pull.repo, &self.pull_base(pull), commit);
        true
    }
}

pub(super) async fn merge(
    State(comments): State<Arc<Comments>>,
    UrlPath((owner, repo, number)): RepoRef,
    request: Request,
) -> Response {
    let base = base(request.headers());
    let squash = match method(request).await {
        Ok(method) => match method.as_deref() {
            None | Some("merge") => false,
            Some("squash") => true,
            Some(_) => return unprocessable("merge_method must be merge or squash"),
        },
        Err(refusal) => return refusal,
    };
    let repos = &comments.tokens.repos;
    let Some(pull) = pull_of(repos, &owner, &repo, &number) else {
        return not_found("Not Found");
    };
    if squash && repos.state.is_some() {
        let message = "a squash's commit is not kept: only a fake without a kept state makes one";
        let message = Json(json!({"message": message}));
        return (StatusCode::NOT_IMPLEMENTED, message).into_response();
    }
    let moving = repos.moving.lock().unwrap();
    let open = (repos.states.current(pull.repo, pull.number)).is_some_and(|s| s.open);
    if !open {
        return unprocessable("Only an open pull request can be merged");
    }
    if repos.state.is_some() {
        repos.states.merged(pull.repo, pull.number, None);
    } else if !repos.merge(pull, squash) {
        return unprocessable("The pull request does not merge onto its base");
    }
    drop(moving);
    // a person merges it: the demo approver
    comments.deliver_pull(&base, "closed", pull, USERS[2].0, None);
    Json(json!({"number": pull.number, "state": "closed", "merged": true})).into_response()
}
