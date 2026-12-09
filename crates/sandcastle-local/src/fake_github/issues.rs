//! The issues and pull requests the stand comments on, and the accounts and
//! the installation that write their comments.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path as UrlPath, State},
    http::header,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{
    Repos, USERS,
    pulls::repo_id,
    request::{RepoRef, base, not_found},
    states::States,
};

/// The demo repository whose issues the stand comments on, and its issues
/// (number, title), each with a page `/{ISSUE_REPO}/issues/{number}`.
pub const ISSUE_REPO: &str = "demo/hello";
///
/// 7 is named by two open PRs of `demo/web` and 8 by three others (one
/// closed, one merged, one from a fork), by words of their bodies
/// ([`PULLS`](super::PULLS)).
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
/// The demo account that opened the fixtures.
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
pub(super) fn account(login: &str) -> Value {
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

/// The path of the page of the issue or PR `number` of `repo`.
pub(super) fn page_path(states: &States, repo: &str, number: u64) -> String {
    let kind = if states.pull(repo, number).is_some() {
        "pull"
    } else {
        "issues"
    };
    format!("/{repo}/{kind}/{number}")
}

/// The global id of `repo`'s issue or PR `number`.
pub(super) fn node_id(repo: &str, number: u64) -> String {
    format!("I_{:08x}_{number}", repo_id(repo))
}

/// The number and title of a known issue or PR of `owner/repo`, which takes
/// comments.
pub(super) fn issue_title(
    states: &States,
    owner: &str,
    repo: &str,
    number: &str,
) -> Option<(u64, String)> {
    let number: u64 = number.parse().ok()?;
    let full_name = format!("{owner}/{repo}");
    let title = match states.pull(&full_name, number) {
        Some(pull) => pull.title.to_owned(),
        None => states.issue(&full_name, number)?.title,
    };
    Some((number, title))
}

/// The issue or PR `number` of `repo` as GitHub's issues API shapes both, a
/// PR with its `pull_request`, its `state` the current one; none if no such.
pub(super) fn issue_json(states: &States, base: &str, repo: &str, number: u64) -> Option<Value> {
    let current = states.current(repo, number)?;
    let mut shown = json!({
        "id": number,
        "node_id": node_id(repo, number),
        "number": number,
        "state": current.state(),
        "html_url": format!("{base}{}", page_path(states, repo, number)),
    });
    let (title, body, login) = if let Some(pull) = states.pull(repo, number) {
        shown["pull_request"] = json!({
            "url": format!("{base}/repos/{repo}/pulls/{number}"),
            "html_url": shown["html_url"],
            "merged_at": current.merged.then_some(MERGED_AT),
        });
        (pull.title.into(), pull.body.into(), ISSUE_AUTHOR.into())
    } else {
        let issue = states.issue(repo, number)?;
        (issue.title, issue.body, issue.login)
    };
    shown["title"] = title.into();
    shown["body"] = (!body.is_empty()).then_some(body).into();
    shown["user"] = account(&login);
    Some(shown)
}

/// `GET /repos/{owner}/{repo}/issues/{number}`: an issue or a pull request;
/// 404 for any other number.
pub(super) async fn issue(
    State(repos): State<Arc<Repos>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, number)): RepoRef,
) -> Response {
    let number = number.parse().ok();
    number
        .and_then(|n| {
            issue_json(
                &repos.states,
                &base(&headers),
                &format!("{owner}/{repo}"),
                n,
            )
        })
        .map_or_else(
            || not_found("Not Found"),
            |shown| Json(shown).into_response(),
        )
}
