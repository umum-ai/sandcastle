//! The issues and pull requests the stand comments on, and the accounts and
//! the installation that write their comments.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path as UrlPath, State},
    http::header,
    response::Response,
};
use serde_json::json;

use super::{
    PULLS, Pull, Repos, USERS,
    request::{RepoRef, base, not_found},
};

/// The demo repository whose issues the stand comments on, and its issues
/// (number, title), each with a page `/{ISSUE_REPO}/issues/{number}`.
pub const ISSUE_REPO: &str = "demo/hello";
///
/// 7 is named by two open PRs of `demo/web` and 8 by three others (one
/// closed, one merged, one from a fork), by words of their bodies
/// ([`PULLS`]).
pub const ISSUES: [(u64, &str); 4] = [
    (1, "Try Sandcastle from a comment"),
    (2, "Another issue to comment on"),
    (7, "Two pull requests of demo/web close this"),
    (8, "Three pull requests of demo/web name this"),
];
/// When the merged PR was merged.
pub(super) const MERGED_AT: &str = "2026-01-01T00:00:00Z";
/// Sandcastle's bot account: the bot of the stand's GitHub App, author
/// (`type: Bot`) of every comment written with its installation's token.
pub const BOT_LOGIN: &str = "sandcastle-stand[bot]";
const BOT_ID: u64 = 1000;
/// Demo bots (`type: Bot`) and their tokens: accounts any demo user can post
/// as, on the issue page or with the token.
pub const BOTS: [(&str, &str); 1] = [("demo-bot[bot]", "ghs_fake_demo_bot_0123456789abcdefgh")];
/// The demo account that opened the issues.
pub(super) const ISSUE_AUTHOR: &str = "demo-approver";

/// The App's installation on the demo repositories.
///
/// The App's installation on the demo repositories: the URL it delivers
/// webhooks to, the secret it signs them with (`X-Hub-Signature-256`), and
/// the App itself: its id and public key, which verify its JWTs, and the
/// lifetime of the installation tokens they mint ([`super::TOKEN_LIFETIME`]
/// as GitHub's), with which Sandcastle writes as [`BOT_LOGIN`].
#[derive(Debug, Clone)]
pub struct Installation {
    pub webhook_url: String,
    pub webhook_secret: String,
    pub app_id: String,
    /// `SubjectPublicKeyInfo` PEM.
    pub public_key: String,
    pub token_lifetime: std::time::Duration,
}

/// A demo account or the bot as GitHub shows a user.
pub(super) fn account(login: &str) -> serde_json::Value {
    let id = USERS.iter().position(|(l, _)| *l == login).map_or_else(
        || {
            BOTS.iter()
                .position(|(l, _)| *l == login)
                .map_or(BOT_ID, |i| 2001 + i as u64)
        },
        |i| i as u64 + 1,
    );
    let kind = if login.ends_with("[bot]") {
        "Bot"
    } else {
        "User"
    };
    json!({"login": login, "id": id, "type": kind})
}

/// The pull request `number` of `repo` (`owner/name`), if the fake serves one.
pub(super) fn pull(repo: &str, number: u64) -> Option<&'static Pull> {
    PULLS.iter().find(|p| p.repo == repo && p.number == number)
}

/// The path of the page of the issue or PR `number` of [`ISSUE_REPO`].
pub(super) fn page_path(number: u64) -> String {
    let kind = if pull(ISSUE_REPO, number).is_some() {
        "pull"
    } else {
        "issues"
    };
    format!("/{ISSUE_REPO}/{kind}/{number}")
}

/// The title of a known issue or PR of `owner/repo` that takes comments
/// (those of [`ISSUE_REPO`]).
pub(super) fn issue_title(owner: &str, repo: &str, number: &str) -> Option<(u64, &'static str)> {
    let number: u64 = number.parse().ok()?;
    if format!("{owner}/{repo}") != ISSUE_REPO {
        return None;
    }
    let issues = ISSUES.iter().copied();
    let pulls = PULLS
        .iter()
        .filter(|p| p.repo == ISSUE_REPO)
        .map(|p| (p.number, p.title));
    let (_, title) = issues.chain(pulls).find(|(n, _)| *n == number)?;
    Some((number, title))
}

/// `GET /repos/{owner}/{repo}/issues/{number}`: an issue of [`ISSUE_REPO`]
/// ([`ISSUES`]) or a pull request of any repository ([`PULLS`]), which
/// GitHub's issues API answers too, with `pull_request`; 404 for any other.
/// Its `state` is the current one.
pub(super) async fn issue(
    State(repos): State<Arc<Repos>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, number)): RepoRef,
) -> Result<Json<serde_json::Value>, Response> {
    let number: u64 = number.parse().map_err(|_| not_found("Not Found"))?;
    let full_name = format!("{owner}/{repo}");
    let status = repos
        .states
        .current(&full_name, number)
        .ok_or_else(|| not_found("Not Found"))?;
    let base = base(&headers);
    let user = account(ISSUE_AUTHOR);
    let Some(pull) = pull(&full_name, number) else {
        let title = ISSUES.iter().find(|(n, _)| *n == number).map(|(_, t)| t);
        let html_url = format!("{base}/{full_name}/issues/{number}");
        let body = json!({"number": number, "title": title, "state": status.state(), "html_url": html_url, "user": user});
        return Ok(Json(body));
    };
    let url = format!("{base}/repos/{full_name}/pulls/{number}");
    let html_url = format!("{base}/{full_name}/pull/{number}");
    let merged_at = status.merged.then_some(MERGED_AT);
    Ok(Json(json!({
        "number": number,
        "title": pull.title,
        "state": status.state(),
        "html_url": html_url,
        "user": user,
        "pull_request": {"url": url, "html_url": html_url, "merged_at": merged_at},
    })))
}
