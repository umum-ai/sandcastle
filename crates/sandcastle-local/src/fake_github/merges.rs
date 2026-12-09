//! `POST /_stand/repos/{owner}/{repo}/pulls/{number}/merge`: a person merges
//! an open PR → `{number, state: "closed", merged: true}`, its
//! `pull_request` `closed` delivered; 404 for no such PR (an issue's number
//! too), 422 `{message}` for one not open.
//!
//! `merge_method` (a form's or JSON's field) says how: `merge`, the default,
//! marks it merged and leaves its base branch where it is, its
//! `merge_commit_sha` the base's tip then; `squash` puts one commit on the
//! base, the PR's `merge_commit_sha`: the tree of its test merge, the base's
//! tip before it the only parent, so that the base does not contain the
//! head. 422 for another value or a PR that does not merge; a squash is
//! refused 501 by a fake that keeps a state, which keeps no such commit.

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
    /// Squashes the open PR `pull` onto its base branch: `false` when it
    /// does not merge.
    fn squash(&self, pull: &Pull) -> bool {
        let head = served_head(self, pull);
        let (Some(commit), Some((_, head))) = (self.squash_commit(pull), head) else {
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
    if !squash {
        let tip = repos.branch(pull.repo, &repos.pull_base(pull));
        (repos.states).merged(pull.repo, pull.number, tip.map(|b| b.sha));
    } else if !repos.squash(pull) {
        return unprocessable("The pull request does not merge onto its base");
    }
    drop(moving);
    // a person merges it: the demo approver
    comments.deliver_pull(&base, "closed", pull, USERS[2].0, None);
    Json(json!({"number": pull.number, "state": "closed", "merged": true})).into_response()
}
