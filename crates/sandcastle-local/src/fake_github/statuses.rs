//! Commit statuses:
//!
//! - `POST /repos/{owner}/{repo}/statuses/{sha}` (JSON `{state, context,
//!   description, target_url}`, all but `state` optional, `context`
//!   `default`) with a live installation token (else 401 `Bad credentials`)
//!   → 201 and the status `{id, node_id, url, state, context, description,
//!   target_url, creator, created_at, updated_at}`; 422 for another `state`
//!   than `error`, `failure`, `pending` and `success`, a `description` over
//!   140 characters, a `target_url` of another scheme than `http(s)`, or a
//!   `sha` that is no commit's
//! - `GET /repos/{owner}/{repo}/commits/{ref}/statuses` (paged) → every
//!   status of the commit, newest first
//! - `GET /repos/{owner}/{repo}/commits/{ref}/status` (paged) → `{state,
//!   statuses, sha, total_count, url}`: the latest of each context, newest
//!   first, and their combined `state`: `failure` when one is `error` or
//!   `failure`, `pending` when there is none or one is pending, else
//!   `success`
//! - `GET /{owner}/{repo}/commit/{ref}`, GitHub's web page of a commit: its
//!   latest statuses
//! - a PR's page shows the latest statuses of its head the same way; a merged
//!   PR's those of the commit its merge put on the base too (its
//!   `merge_commit_sha`, when not null), each commit's under a link to its
//!   page, and once when the merge put the head itself there

use std::{collections::BTreeSet, fmt::Write as _, sync::Arc};

use axum::{
    Json,
    extract::{Path as UrlPath, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    BOT_LOGIN, Pull, Repos,
    comments::{Comments, bad_credentials},
    commits::no_commit,
    escape,
    issues::account,
    page::page,
    pull_files::served_head,
    request::{Params, RepoRef, base, invalid, not_found, paged, paging, parsed, presented},
    states::Status,
};

/// The longest description GitHub takes, in characters.
const DESCRIPTION: usize = 140;

/// A status of a commit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct CommitStatus {
    id: usize,
    repo: String,
    sha: String,
    state: String,
    context: String,
    description: Option<String>,
    target_url: Option<String>,
    created_at: String,
}

impl CommitStatus {
    fn json(&self, base: &str) -> Value {
        json!({
            "id": self.id,
            "node_id": format!("SC_{}", self.id),
            "url": format!("{base}/repos/{}/statuses/{}", self.repo, self.sha),
            "state": self.state,
            "context": self.context,
            "description": self.description,
            "target_url": self.target_url,
            "creator": account(BOT_LOGIN),
            "created_at": self.created_at,
            "updated_at": self.created_at,
        })
    }
}

impl Repos {
    /// The statuses of the commit `sha` of `repo`, newest first.
    fn statuses(&self, repo: &str, sha: &str) -> Vec<CommitStatus> {
        let mut all = self.statuses.lock().unwrap().clone();
        all.retain(|s| s.repo == repo && s.sha == sha);
        all.reverse();
        all
    }

    /// The latest status of each context of the commit `sha` of `repo`.
    fn latest_statuses(&self, repo: &str, sha: &str) -> Vec<CommitStatus> {
        let mut latest = self.statuses(repo, sha);
        let mut seen = BTreeSet::new();
        latest.retain(|s| seen.insert(s.context.clone()));
        latest
    }

    /// The commit a ref names, or the refusal: its repository and its SHA.
    fn commit(&self, (owner, repo, reference): &(String, String, String)) -> Commit {
        let repo = format!("{owner}/{repo}");
        if !self.by_name.contains_key(&repo) {
            return Err(not_found("Not Found"));
        }
        let commit = self.find(&repo, reference);
        let commit = commit.ok_or_else(|| no_commit(reference))?;
        Ok((repo, commit.sha))
    }
}

type Commit = Result<(String, String), Response>;

/// GitHub's 422 for the field `field` of a status, `message` why.
fn refused(field: &str, message: &str) -> Response {
    invalid(&json!({"resource": "Status", "code": "custom", "field": field, "message": message}))
}

/// `POST /repos/{owner}/{repo}/statuses/{sha}`.
pub(super) async fn create(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath(path): RepoRef,
    request: axum::body::Bytes,
) -> Response {
    if !comments.tokens.valid(presented(&headers)) {
        return bad_credentials();
    }
    let repos = &comments.tokens.repos;
    let (repo, sha) = match repos.commit(&path) {
        Ok((repo, sha)) if sha == path.2 => (repo, sha),
        Ok(_) => return no_commit(&path.2),
        Err(refusal) => return refusal,
    };
    let asked = match parsed(&request) {
        Ok(asked) => asked,
        Err(refusal) => return refusal,
    };
    let field = |name: &str| asked[name].as_str().map(str::to_owned);
    let known = |s: &String| ["error", "failure", "pending", "success"].contains(&s.as_str());
    let Some(state) = field("state").filter(known) else {
        return refused("state", "State must be error, failure, pending or success");
    };
    let (description, target_url) = (field("description"), field("target_url"));
    if (description.as_ref()).is_some_and(|d| d.chars().count() > DESCRIPTION) {
        let message = "Description is too long (maximum is 140 characters)";
        return refused("description", message);
    }
    let http = |url: &String| url.starts_with("http://") || url.starts_with("https://");
    if target_url.as_ref().is_some_and(|url| !http(url)) {
        return refused("target_url", "Target URL must use http(s) scheme");
    }
    let mut statuses = repos.statuses.lock().unwrap();
    let status = CommitStatus {
        id: statuses.len() + 1,
        repo,
        sha,
        state,
        context: field("context").unwrap_or_else(|| "default".into()),
        description,
        target_url,
        created_at: comments.now(),
    };
    statuses.push(status.clone());
    drop(statuses);
    (StatusCode::CREATED, Json(status.json(&base(&headers)))).into_response()
}

/// `GET /repos/{owner}/{repo}/commits/{ref}/statuses`.
pub(super) async fn list(
    State(repos): State<Arc<Repos>>,
    headers: header::HeaderMap,
    UrlPath(path): RepoRef,
    Query(params): Query<Params>,
) -> Response {
    let (repo, sha) = match repos.commit(&path) {
        Ok(commit) => commit,
        Err(refusal) => return refusal,
    };
    let all = repos.statuses(&repo, &sha);
    let base = base(&headers);
    let (listed, at) = one_page(&all, &base, &params);
    let url = format!("{base}/repos/{repo}/commits/{sha}/statuses?");
    paged(&listed, &url, at, all.len())
}

/// `GET /repos/{owner}/{repo}/commits/{ref}/status`.
pub(super) async fn combined(
    State(repos): State<Arc<Repos>>,
    headers: header::HeaderMap,
    UrlPath(path): RepoRef,
    Query(params): Query<Params>,
) -> Response {
    let (repo, sha) = match repos.commit(&path) {
        Ok(commit) => commit,
        Err(refusal) => return refusal,
    };
    let latest = repos.latest_statuses(&repo, &sha);
    let any = |states: &[&str]| latest.iter().any(|s| states.contains(&s.state.as_str()));
    let state = if any(&["error", "failure"]) {
        "failure"
    } else if latest.is_empty() || any(&["pending"]) {
        "pending"
    } else {
        "success"
    };
    let base = base(&headers);
    let (listed, at) = one_page(&latest, &base, &params);
    let url = format!("{base}/repos/{repo}/commits/{sha}/status");
    let combined = json!({
        "state": state,
        "statuses": listed,
        "sha": sha,
        "total_count": latest.len(),
        "url": url,
    });
    paged(&combined, &format!("{url}?"), at, latest.len())
}

/// The page of `all` that `params` ask for, as JSON, and which it is.
fn one_page(all: &[CommitStatus], base: &str, params: &Params) -> (Vec<Value>, (usize, usize)) {
    let (per_page, page) = paging(params);
    let skipped = (page - 1).saturating_mul(per_page);
    let listed = all.iter().skip(skipped).take(per_page);
    (listed.map(|s| s.json(base)).collect(), (per_page, page))
}

/// The latest statuses of the commit `sha` of `repo`, as the items of a
/// page's list.
fn items(repos: &Repos, repo: &str, sha: &str) -> String {
    let latest = repos.latest_statuses(repo, sha);
    latest.iter().fold(String::new(), |mut out, s| {
        let details = (s.target_url.as_ref()).map_or_else(String::new, |url| {
            format!(" <a href=\"{}\">Details</a>", escape(url))
        });
        let _ = write!(
            out,
            "<li><b class=\"context\">{}</b> <span class=\"state\">{}</span> {}{details}</li>",
            escape(&s.context),
            s.state,
            escape(s.description.as_deref().unwrap_or_default()),
        );
        out
    })
}

/// The section of a page that lists `items`.
fn section(items: &str) -> String {
    format!("<h2>Statuses</h2><ul id=\"statuses\">{items}</ul>")
}

/// The statuses the page of `pull`, now `status`, shows: its head's, and
/// once merged those of the commit its merge put on the base too, each
/// under its commit.
pub(super) fn pull_html(repos: &Repos, pull: &Pull, status: &Status) -> String {
    let head = served_head(repos, pull).map(|(from, head)| (from, head.sha));
    if !status.merged {
        return head.map_or_else(String::new, |(_, sha)| {
            section(&items(repos, pull.repo, &sha))
        });
    }
    let merge = status.merge_commit.clone().map(|sha| (pull.repo, sha));
    let mut commits: Vec<_> = head.into_iter().chain(merge).collect();
    commits.dedup_by(|a, b| a.1 == b.1);
    let groups = commits.iter().fold(String::new(), |mut out, (from, sha)| {
        // a fork's head has its page in the fork, its statuses in `pull.repo`
        let items = items(repos, pull.repo, sha);
        let commit = format!("commit <a href=\"/{from}/commit/{sha}\">{sha}</a>");
        let _ = write!(out, "<li>{commit}<ul>{items}</ul></li>");
        out
    });
    section(&groups)
}

/// `GET /{owner}/{repo}/commit/{ref}`.
pub(super) async fn commit_page(
    State(repos): State<Arc<Repos>>,
    UrlPath(path): RepoRef,
) -> Response {
    let Ok((repo, sha)) = repos.commit(&path) else {
        return page(StatusCode::NOT_FOUND, "Not Found", "<p>No such commit.</p>");
    };
    let body = format!(
        "<p><a href=\"/{repo}/tree/{sha}\">Files</a></p>{}",
        section(&items(&repos, &repo, &sha))
    );
    page(StatusCode::OK, &format!("{repo} commit {sha}"), &body)
}
