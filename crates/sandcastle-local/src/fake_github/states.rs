//! The state of the stand's issues and pull requests, which
//! `/_stand/…/close`, `…/reopen` and `…/merge` change, and the pull requests
//! created, in memory.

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
    ISSUE_REPO, ISSUES, PULLS, Pull, Repos,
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

/// The current [`Status`] of every issue and PR that changed since the start
/// (the others have their fixture's), and the PRs created
/// (`POST /repos/{owner}/{repo}/pulls`).
#[derive(Debug, Default)]
pub(super) struct States(
    pub(super) Mutex<HashMap<(String, u64), Status>>,
    /// The PRs created, in the order created; leaked, as a fixture of
    /// [`PULLS`] lives for the whole process.
    Mutex<Vec<&'static Pull>>,
);

/// A created PR as the kept state holds it (`persist`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Created {
    repo: String,
    number: u64,
    title: String,
    body: String,
    head: String,
    base: String,
}

impl Created {
    fn of(p: &Pull) -> Self {
        Self {
            repo: p.repo.into(),
            number: p.number,
            title: p.title.into(),
            body: p.body.into(),
            head: p.head.into(),
            base: p.base.unwrap_or_default().into(),
        }
    }

    /// The PR: open, from a branch of its own repository.
    fn leak(self) -> &'static Pull {
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        Box::leak(Box::new(Pull {
            repo: leak(self.repo),
            number: self.number,
            title: leak(self.title),
            body: leak(self.body),
            head: leak(self.head),
            base: Some(leak(self.base)),
            state: "open",
            merged: false,
            fork: None,
            head_deleted: false,
        }))
    }
}

impl States {
    /// The pull request `number` of `repo` (`owner/name`): a fixture of
    /// [`PULLS`] or one created.
    pub(super) fn pull(&self, repo: &str, number: u64) -> Option<&'static Pull> {
        self.pulls()
            .into_iter()
            .find(|p| p.repo == repo && p.number == number)
    }

    /// Every pull request: the fixtures, then those created.
    pub(super) fn pulls(&self) -> Vec<&'static Pull> {
        let created = self.1.lock().unwrap();
        PULLS.iter().chain(created.iter().copied()).collect()
    }

    /// Creates an open PR of `repo` from `head` into `base`, numbered above
    /// every issue and PR the repository has.
    pub(super) fn create(
        &self,
        repo: &str,
        (title, body): (&str, &str),
        (head, base): (&str, &str),
    ) -> &'static Pull {
        let issues = ISSUES
            .iter()
            .map(|(n, _)| *n)
            .filter(|_| repo == ISSUE_REPO);
        let mut created = self.1.lock().unwrap();
        let pulls = PULLS.iter().chain(created.iter().copied());
        let numbers = pulls.filter(|p| p.repo == repo).map(|p| p.number);
        let number = issues.chain(numbers).max().unwrap_or(0) + 1;
        let pull = Created {
            repo: repo.into(),
            number,
            title: title.into(),
            body: body.into(),
            head: head.into(),
            base: base.into(),
        }
        .leak();
        created.push(pull);
        drop(created);
        pull
    }

    /// The PRs created, as the kept state holds them.
    pub(super) fn created(&self) -> Vec<Created> {
        let created = self.1.lock().unwrap();
        created.iter().map(|p| Created::of(p)).collect()
    }

    /// Puts `kept` in place of the PRs created, leaking only those not in
    /// memory yet (the kept state is restored at every request).
    pub(super) fn restore_created(&self, kept: Vec<Created>) {
        let mut created = self.1.lock().unwrap();
        let restored = kept
            .into_iter()
            .map(|c| {
                let known = created.iter().copied();
                let mut known = known.filter(|p| p.repo == c.repo && p.number == c.number);
                known.next().unwrap_or_else(|| c.leak())
            })
            .collect();
        *created = restored;
    }

    /// What the fixtures say of `repo`'s issue or PR `number` (a created PR
    /// is open); none if no such.
    fn initial(&self, repo: &str, number: u64) -> Option<Status> {
        if let Some(p) = self.pull(repo, number) {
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

    /// The current status of `repo`'s issue or PR `number`; none if no such.
    pub(super) fn current(&self, repo: &str, number: u64) -> Option<Status> {
        let initial = self.initial(repo, number)?;
        let all = self.0.lock().unwrap();
        Some(
            all.get(&(repo.to_owned(), number))
                .copied()
                .unwrap_or(initial),
        )
    }

    /// Marks the open PR `number` of `repo` closed and merged, as GitHub
    /// does once its base branch contains its head.
    pub(super) fn merged(&self, repo: &str, number: u64) {
        self.change(repo, number, |s| {
            Ok(if s.open {
                Status {
                    open: false,
                    merged: true,
                }
            } else {
                s
            })
        });
    }

    /// Changes the status with `f`, atomically: the new status, `f`'s refusal,
    /// or none if there is no such issue or PR.
    fn change(
        &self,
        repo: &str,
        number: u64,
        f: impl FnOnce(Status) -> Result<Status, &'static str>,
    ) -> Option<Result<Status, &'static str>> {
        let initial = self.initial(repo, number)?;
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
            if repos.states.pull(&repo, number).is_some() {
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
        .is_ok_and(|n| repos.states.pull(&format!("{owner}/{repo}"), n).is_some());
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
