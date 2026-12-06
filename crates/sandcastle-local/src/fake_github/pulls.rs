//! The stand's pull requests (`/repos/…/pulls/{number}`) and the pushes to
//! their heads (`/_stand/…/push`).

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Json,
    extract::{Path as UrlPath, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;
use sha1::{Digest, Sha1};

use super::{
    ISSUE_REPO, Repos,
    repos::{Branch, File, commit_sha},
    request::{RepoRef, base, not_found},
};

/// A pull request the fake serves (`GET …/pulls/{number}`).
pub struct Pull {
    pub repo: &'static str,
    pub number: u64,
    pub title: &'static str,
    /// Its head branch.
    pub head: &'static str,
    /// `open` or `closed`.
    pub state: &'static str,
    /// Whether it was merged (then `closed`).
    pub merged: bool,
    /// The repository its head lives in, when that is a fork: its head
    /// branch is no branch the fake serves, and its SHA no commit.
    pub fork: Option<&'static str>,
}

/// The stand's pull requests of [`ISSUE_REPO`].
///
/// The stand's pull requests of [`ISSUE_REPO`], numbered apart from its
/// issues ([`ISSUES`](super::ISSUES)): 3 open, its head greeting differently from `main`;
/// 4 closed, with a head of its own; 5 from a fork; 6 merged, with a head of
/// its own.
pub const PULLS: [Pull; 4] = [
    Pull {
        repo: ISSUE_REPO,
        number: 3,
        title: "A new greeting",
        head: "pr-greeting",
        state: "open",
        merged: false,
        fork: None,
    },
    Pull {
        repo: ISSUE_REPO,
        number: 4,
        title: "A greeting that was never merged",
        head: "pr-closed",
        state: "closed",
        merged: false,
        fork: None,
    },
    Pull {
        repo: ISSUE_REPO,
        number: 5,
        title: "A greeting from a fork",
        head: "patch-1",
        state: "open",
        merged: false,
        fork: Some("demo-fork/hello"),
    },
    Pull {
        repo: ISSUE_REPO,
        number: 6,
        title: "A greeting that was merged",
        head: "pr-merged",
        state: "closed",
        merged: true,
        fork: None,
    },
];

impl Repos {
    /// Pushes a new commit to the head branch of the same-repository PR
    /// `pull`: its tree with a greeting no earlier head had. Returns the
    /// commit's SHA and greeting.
    fn push(&self, pull: &Pull) -> Option<(String, String)> {
        let head = self.branch(pull.repo, pull.head)?;
        let mut pushes = self.pushes.lock().unwrap();
        let commits = pushes
            .entry((pull.repo.to_owned(), pull.head.to_owned()))
            .or_default();
        let k = commits.len() + 1;
        let repo = pull.repo.rsplit('/').next().unwrap_or(pull.repo);
        let greeting = format!("{repo} from pull request {}, push {k}\n", pull.number);
        let mut files = head.files;
        files.insert(
            "greeting.txt".into(),
            File {
                contents: greeting.clone().into_bytes(),
                exec: false,
            },
        );
        let sha = commit_sha(pull.repo, &format!("{} push {k}", pull.head), &files);
        commits.push(Branch {
            sha: sha.clone(),
            files,
        });
        drop(pushes);
        Some((sha, greeting))
    }
}

/// The pull request `number` of `owner/repo`, if the fake serves one.
fn pull_of(owner: &str, repo: &str, number: &str) -> Option<&'static Pull> {
    let full_name = format!("{owner}/{repo}");
    PULLS
        .iter()
        .find(|p| p.repo == full_name && number.parse() == Ok(p.number))
}

/// A repository as a PR's `head.repo` or `base.repo` shows it; its id a
/// stable number of its name.
fn repo_json(full_name: &str) -> serde_json::Value {
    let hash = Sha1::digest(full_name.as_bytes());
    let id = u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]);
    let (owner, name) = full_name.split_once('/').unwrap_or(("", full_name));
    json!({"id": id, "name": name, "full_name": full_name, "owner": {"login": owner}})
}

/// `GET /repos/{owner}/{repo}/pulls/{number}`.
pub(super) async fn pull_request(
    State(repos): State<Arc<Repos>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, number)): RepoRef,
) -> Response {
    let Some(pull) = pull_of(&owner, &repo, &number) else {
        return not_found("Not Found");
    };
    let default = repos.default_branch(pull.repo);
    let Some(base_head) = repos.branch(pull.repo, &default) else {
        return not_found("Not Found");
    };
    let (head_repo, head_sha) = match pull.fork {
        Some(fork) => (fork, commit_sha(fork, pull.head, &BTreeMap::new())),
        None => match repos.branch(pull.repo, pull.head) {
            Some(head) => (pull.repo, head.sha),
            None => return not_found("Not Found"),
        },
    };
    let base = base(&headers);
    let n = pull.number;
    let label = |full_name: &str, branch: &str| {
        format!(
            "{}:{branch}",
            full_name.split('/').next().unwrap_or_default()
        )
    };
    Json(json!({
        "url": format!("{base}/repos/{}/pulls/{n}", pull.repo),
        "html_url": format!("{base}/{}/pull/{n}", pull.repo),
        "number": n,
        "state": pull.state,
        "title": pull.title,
        "merged": pull.merged,
        "head": {
            "label": label(head_repo, pull.head),
            "ref": pull.head,
            "sha": head_sha,
            "repo": repo_json(head_repo),
        },
        "base": {
            "label": label(pull.repo, &default),
            "ref": default,
            "sha": base_head.sha,
            "repo": repo_json(pull.repo),
        },
    }))
    .into_response()
}

/// `POST /_stand/repos/{owner}/{repo}/pulls/{number}/push`.
pub(super) async fn push(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, number)): RepoRef,
) -> Response {
    let Some(pull) = pull_of(&owner, &repo, &number) else {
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
    match repos.push(pull) {
        Some((sha, greeting)) => Json(json!({
            "number": pull.number,
            "ref": pull.head,
            "sha": sha,
            "greeting": greeting.trim_end(),
        }))
        .into_response(),
        None => not_found("Branch not found"),
    }
}
