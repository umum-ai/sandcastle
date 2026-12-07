//! The state of the stand's issues and pull requests, which
//! `/_stand/…/close`, `…/reopen` and `…/merge` change, in memory.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    Json,
    extract::{Path as UrlPath, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{
    ISSUE_REPO, ISSUES, Repos,
    issues::pull,
    request::{RepoRef, not_found},
};

/// Whether an issue or PR is open, and whether a PR was merged (then closed).
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(super) struct Status {
    pub(super) open: bool,
    pub(super) merged: bool,
}

impl Status {
    pub(super) const fn state(self) -> &'static str {
        if self.open { "open" } else { "closed" }
    }
}

/// The current [`Status`] of every issue and PR that changed since the start;
/// the others have their fixture's.
#[derive(Debug, Default)]
pub(super) struct States(pub(super) Mutex<HashMap<(String, u64), Status>>);

/// What the fixtures say of `repo`'s issue or PR `number`; none if no such.
fn initial(repo: &str, number: u64) -> Option<Status> {
    if let Some(p) = pull(repo, number) {
        return Some(Status {
            open: p.state == "open",
            merged: p.merged,
        });
    }
    let issue = repo == ISSUE_REPO && ISSUES.iter().any(|(n, _)| *n == number);
    issue.then_some(Status {
        open: true,
        merged: false,
    })
}

impl States {
    /// The current status of `repo`'s issue or PR `number`; none if no such.
    pub(super) fn current(&self, repo: &str, number: u64) -> Option<Status> {
        let initial = initial(repo, number)?;
        let all = self.0.lock().unwrap();
        Some(
            all.get(&(repo.to_owned(), number))
                .copied()
                .unwrap_or(initial),
        )
    }

    /// Changes the status with `f`, atomically: the new status, `f`'s refusal,
    /// or none if there is no such issue or PR.
    fn change(
        &self,
        repo: &str,
        number: u64,
        f: impl FnOnce(Status) -> Result<Status, &'static str>,
    ) -> Option<Result<Status, &'static str>> {
        let initial = initial(repo, number)?;
        let mut all = self.0.lock().unwrap();
        let slot = all.entry((repo.to_owned(), number)).or_insert(initial);
        let changed = f(*slot);
        if let Ok(status) = changed {
            *slot = status;
        }
        drop(all);
        Some(changed)
    }
}

/// The answer to a change: `{number, state}`, and `merged` for a PR; 404 for
/// no such issue or PR, 422 `{message}` for an impossible change.
fn answer(
    repos: &Repos,
    (owner, repo, number): (String, String, String),
    f: impl FnOnce(Status) -> Result<Status, &'static str>,
) -> Response {
    let repo = format!("{owner}/{repo}");
    let Ok(number) = number.parse() else {
        return not_found("Not Found");
    };
    match repos.states.change(&repo, number, f) {
        None => not_found("Not Found"),
        Some(Err(message)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"message": message})),
        )
            .into_response(),
        Some(Ok(status)) => {
            let mut body = json!({"number": number, "state": status.state()});
            if pull(&repo, number).is_some() {
                body["merged"] = status.merged.into();
            }
            Json(body).into_response()
        }
    }
}

/// `POST /_stand/repos/{owner}/{repo}/issues/{number}/close`: closes an issue
/// or a PR (not merged).
pub(super) async fn close(State(repos): State<Arc<Repos>>, UrlPath(path): RepoRef) -> Response {
    answer(&repos, path, |s| Ok(Status { open: false, ..s }))
}

/// `POST /_stand/repos/{owner}/{repo}/issues/{number}/reopen`: reopens an
/// issue or a closed PR that was not merged.
pub(super) async fn reopen(State(repos): State<Arc<Repos>>, UrlPath(path): RepoRef) -> Response {
    answer(&repos, path, |s| {
        if s.merged {
            Err("A merged pull request cannot be reopened")
        } else {
            Ok(Status { open: true, ..s })
        }
    })
}

/// `POST /_stand/repos/{owner}/{repo}/pulls/{number}/merge`: merges an open
/// PR; 404 for an issue.
pub(super) async fn merge(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, number)): RepoRef,
) -> Response {
    let is_pull = number
        .parse()
        .is_ok_and(|n| pull(&format!("{owner}/{repo}"), n).is_some());
    if !is_pull {
        return not_found("Not Found");
    }
    answer(&repos, (owner, repo, number), |s| {
        if s.open {
            Ok(Status {
                open: false,
                merged: true,
            })
        } else {
            Err("Only an open pull request can be merged")
        }
    })
}
