//! The stand's pull requests (`/repos/…/pulls/{number}`, `/repos/…/pulls`)
//! and the pushes to their heads.

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Json,
    extract::{Path as UrlPath, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;
use sha1::{Digest, Sha1};

use super::{
    ISSUE_REPO, Repos,
    pull_files::{pull_changes, served_head},
    repos::{Branch, File, commit_sha},
    request::{Params, Repo, RepoRef, base, not_found, paging},
};

/// A pull request the fake serves (`GET …/pulls/{number}`): one of
/// [`PULLS`], or one created (`POST …/pulls`).
#[derive(Debug)]
pub struct Pull {
    pub repo: &'static str,
    pub number: u64,
    pub title: &'static str,
    /// Its description, where closing keywords name issues.
    pub body: &'static str,
    /// Its head branch.
    pub head: &'static str,
    /// Its base branch; none for the repository's default branch now.
    pub base: Option<&'static str>,
    /// `open` or `closed`.
    pub state: &'static str,
    /// Whether it was merged (then `closed`).
    pub merged: bool,
    /// The repository its head lives in, when that is a fork: its head
    /// branch is no branch the fake serves, and its SHA no commit.
    pub fork: Option<&'static str>,
    /// Whether its head branch was deleted: the branch is gone (its name
    /// resolves to nothing), while its last head commit stays readable by
    /// its SHA, as GitHub keeps `refs/pull/N/head`.
    pub head_deleted: bool,
}

/// The stand's pull requests, numbered per repository.
///
/// Those of [`ISSUE_REPO`], numbered apart from its issues
/// ([`ISSUES`](super::ISSUES)): 3 open, its head greeting differently from
/// `main`; 4 closed, with a head of its own; 5 from a fork; 6 merged, with a
/// head of its own; 9 open, a basis for a command; 10 open, its body `Fixes
/// #9`; 11 merged, its head branch `pr-deleted` deleted. Those of `demo/web` (1 and 2 open, 3 closed, 4 merged, 5 from a
/// fork) name issues 7 and 8 of `demo/hello` in their bodies, as GitHub's
/// closing keywords do.
pub const PULLS: [Pull; 12] = [
    Pull {
        repo: ISSUE_REPO,
        number: 3,
        title: "A new greeting",
        body: "",
        head: "pr-greeting",
        base: None,
        state: "open",
        merged: false,
        fork: None,
        head_deleted: false,
    },
    Pull {
        repo: ISSUE_REPO,
        number: 4,
        title: "A greeting that was never merged",
        body: "",
        head: "pr-closed",
        base: None,
        state: "closed",
        merged: false,
        fork: None,
        head_deleted: false,
    },
    Pull {
        repo: ISSUE_REPO,
        number: 5,
        title: "A greeting from a fork",
        body: "",
        head: "patch-1",
        base: None,
        state: "open",
        merged: false,
        fork: Some("demo-fork/hello"),
        head_deleted: false,
    },
    Pull {
        repo: ISSUE_REPO,
        number: 6,
        title: "A greeting that was merged",
        body: "",
        head: "pr-merged",
        base: None,
        state: "closed",
        merged: true,
        fork: None,
        head_deleted: false,
    },
    Pull {
        repo: ISSUE_REPO,
        number: 9,
        title: "A pull request as a basis",
        body: "",
        head: "pr-basis",
        base: None,
        state: "open",
        merged: false,
        fork: None,
        head_deleted: false,
    },
    Pull {
        repo: ISSUE_REPO,
        number: 10,
        title: "A pull request that fixes another",
        body: "Fixes #9",
        head: "pr-fixes",
        base: None,
        state: "open",
        merged: false,
        fork: None,
        head_deleted: false,
    },
    Pull {
        repo: ISSUE_REPO,
        number: 11,
        title: "A greeting merged, its branch deleted",
        body: "",
        head: "pr-deleted",
        base: None,
        state: "closed",
        merged: true,
        fork: None,
        head_deleted: true,
    },
    Pull {
        repo: "demo/web",
        number: 1,
        title: "An older greeting",
        body: "Closes demo/hello#7",
        head: "linked-older",
        base: None,
        state: "open",
        merged: false,
        fork: None,
        head_deleted: false,
    },
    Pull {
        repo: "demo/web",
        number: 2,
        title: "A newer greeting",
        body: "Adds a newer greeting.\n\ncloses demo/hello#7",
        head: "linked-newer",
        base: None,
        state: "open",
        merged: false,
        fork: None,
        head_deleted: false,
    },
    Pull {
        repo: "demo/web",
        number: 3,
        title: "A greeting closed unmerged",
        body: "Fixes demo/hello#8",
        head: "linked-closed",
        base: None,
        state: "closed",
        merged: false,
        fork: None,
        head_deleted: false,
    },
    Pull {
        repo: "demo/web",
        number: 4,
        title: "A greeting merged",
        body: "Resolves demo/hello#8",
        head: "linked-merged",
        base: None,
        state: "closed",
        merged: true,
        fork: None,
        head_deleted: false,
    },
    Pull {
        repo: "demo/web",
        number: 5,
        title: "A greeting from a fork of web",
        body: "Closes demo/hello#8",
        head: "patch-8",
        base: None,
        state: "open",
        merged: false,
        fork: Some("demo-fork/web"),
        head_deleted: false,
    },
];

impl Repos {
    /// Pushes a new commit to the head branch of the same-repository PR
    /// `pull`: its tree with a greeting no earlier head had. Returns the
    /// commit's SHA and greeting.
    pub(super) fn push(&self, pull: &Pull) -> Option<(String, String)> {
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
pub(super) fn pull_of(
    repos: &Repos,
    owner: &str,
    repo: &str,
    number: &str,
) -> Option<&'static Pull> {
    repos
        .states
        .pull(&format!("{owner}/{repo}"), number.parse().ok()?)
}

/// The stable id of the repository `full_name`.
pub(super) fn repo_id(full_name: &str) -> u32 {
    let hash = Sha1::digest(full_name.as_bytes());
    u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]])
}

/// A repository as a PR's `head.repo` or `base.repo` shows it.
fn repo_json(full_name: &str) -> serde_json::Value {
    let (owner, name) = full_name.split_once('/').unwrap_or(("", full_name));
    json!({"id": repo_id(full_name), "name": name, "full_name": full_name, "owner": {"login": owner}})
}

/// The pull request as GitHub shapes it, its state the current one, its
/// files those of its base and head now (`changed_files`, `additions`,
/// `deletions`; `commits` its first and each push); none when a branch it
/// names is missing.
pub(super) fn pull_json(repos: &Repos, base: &str, pull: &Pull) -> Option<serde_json::Value> {
    let base_ref = repos.pull_base(pull);
    let base_head = repos.branch(pull.repo, &base_ref)?;
    let changes = pull_changes(repos, pull)?;
    let (head_repo, head_sha) = match (pull.fork, served_head(repos, pull)) {
        (_, Some((repo, head))) => (repo, head.sha),
        (Some(fork), None) => (fork, commit_sha(fork, pull.head, &BTreeMap::new())),
        (None, None) => return None,
    };
    let n = pull.number;
    let label = |full_name: &str, branch: &str| {
        format!(
            "{}:{branch}",
            full_name.split('/').next().unwrap_or_default()
        )
    };
    let status = repos.states.current(pull.repo, n)?;
    let (mergeable, mergeable_state, merge_commit) = repos.mergeability(pull, status.open);
    let key = (pull.repo.to_owned(), pull.head.to_owned());
    let pushes = repos.pushes.lock().unwrap().get(&key).map_or(0, Vec::len);
    Some(json!({
        "url": format!("{base}/repos/{}/pulls/{n}", pull.repo),
        "html_url": format!("{base}/{}/pull/{n}", pull.repo),
        "number": n,
        "state": status.state(),
        "title": pull.title,
        "body": pull.body,
        "merged": status.merged,
        "commits": 1 + pushes,
        "additions": changes.iter().map(|c| c.additions).sum::<usize>(),
        "deletions": changes.iter().map(|c| c.deletions).sum::<usize>(),
        "changed_files": changes.len(),
        "mergeable": mergeable,
        "mergeable_state": mergeable_state,
        "merge_commit_sha": merge_commit,
        "head": {
            "label": label(head_repo, pull.head),
            "ref": pull.head,
            "sha": head_sha,
            "repo": repo_json(head_repo),
        },
        "base": {
            "label": label(pull.repo, &base_ref),
            "ref": base_ref,
            "sha": base_head.sha,
            "repo": repo_json(pull.repo),
        },
    }))
}

/// `GET /repos/{owner}/{repo}/pulls/{number}`.
pub(super) async fn pull_request(
    State(repos): State<Arc<Repos>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, number)): RepoRef,
) -> Response {
    pull_of(&repos, &owner, &repo, &number)
        .and_then(|pull| pull_json(&repos, &base(&headers), pull))
        .map_or_else(|| not_found("Not Found"), |json| Json(json).into_response())
}

/// `GET /repos/{owner}/{repo}/pulls?state=open|closed|all`: the repository's
/// PRs in that state, newest (the highest number) first, a page of them
/// (`per_page`, default 30, at most 100; `page` from 1) with the `Link`
/// header of the next and last pages, as GitHub does; 404 for an unknown
/// repository, 422 for another `state`.
pub(super) async fn pulls(
    State(repos): State<Arc<Repos>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo)): Repo,
    Query(params): Query<Params>,
) -> Response {
    let full_name = format!("{owner}/{repo}");
    if !repos.by_name.contains_key(&full_name) {
        return not_found("Not Found");
    }
    let state = params.get("state").map_or("open", String::as_str);
    if !["open", "closed", "all"].contains(&state) {
        let message = json!({"message": "Validation Failed", "errors": [{"resource": "Issue", "code": "invalid", "field": "state"}]});
        return (StatusCode::UNPROCESSABLE_ENTITY, Json(message)).into_response();
    }
    let (per_page, page) = paging(&params);
    let mut matching: Vec<_> = (repos.states.pulls().into_iter())
        .filter(|p| p.repo == full_name)
        .filter(|p| {
            let current = repos.states.current(p.repo, p.number);
            current.is_some_and(|s| state == "all" || s.state() == state)
        })
        .collect();
    matching.sort_by_key(|p| std::cmp::Reverse(p.number));
    let base = base(&headers);
    let listed: Vec<_> = matching
        .iter()
        .skip((page - 1).saturating_mul(per_page))
        .take(per_page)
        .filter_map(|p| pull_json(&repos, &base, p))
        .collect();
    let mut response = Json(listed).into_response();
    let last = matching.len().div_ceil(per_page);
    if page < last {
        let link = |n: usize, rel: &str| {
            format!(
                "<{base}/repos/{full_name}/pulls?state={state}&per_page={per_page}&page={n}>; rel=\"{rel}\""
            )
        };
        let value = format!("{}, {}", link(page + 1, "next"), link(last, "last"));
        response
            .headers_mut()
            .insert(header::LINK, value.parse().expect("a header value"));
    }
    response
}
