//! GitHub's webhook endpoint, [`WEBHOOK_PATH`] (PRD §6.5, §11.2): a delivery
//! is taken only when its `X-Hub-Signature-256` verifies over the exact
//! bytes received under the instance's webhook secret; a missing or wrong
//! signature, or an instance without a secret, is refused with 401
//! `{"code": "unauthorized", "message": …}` and nothing is recorded.
//!
//! A taken delivery is a command by comment only when it is an
//! `issue_comment` `created` on an issue (not a pull request), sent by the
//! comment's author, who is no bot, whose body starts with the word
//! `sandcastle`, whose author is in `allow` and may write to the issue's
//! repository (GitHub's collaborator permission `admin` or `write`). Any
//! other is ignored (204), nothing recorded. A permission that cannot be
//! read is answered 502 `github_unavailable`, nothing recorded. A command
//! is recorded with its reply ([`sandcastle_core::replies`]) and answered
//! 202; the reply is posted then, or later by `serve`'s pass.

use std::sync::Arc;

use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use sandcastle_core::{
    ops::{OpError, Ops},
    replies::Reply,
    staging::{rfc3339, valid_name},
    webhook::{EVENT_HEADER, ISSUE_COMMENT, IssueComment, SIGNATURE_HEADER, verifies},
};

use crate::{links, mcp::Stagings};

/// The path GitHub (the stand's fake) delivers webhooks to, under the
/// instance's `public_url`.
pub const WEBHOOK_PATH: &str = "/github/webhook";

/// The surface a command by comment records.
pub const COMMENT_SURFACE: &str = "comment";

/// The webhook secret, when the instance has one, and the core.
#[derive(Clone)]
pub(crate) struct Webhook {
    pub(crate) secret: Option<Arc<str>>,
    pub(crate) ops: Arc<Ops>,
}

pub(crate) async fn delivery(
    State(hook): State<Webhook>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let signed = headers.get(SIGNATURE_HEADER).and_then(|v| v.to_str().ok());
    let verified = match (&hook.secret, signed) {
        (Some(secret), Some(signed)) => verifies(secret.as_bytes(), &body, signed),
        _ => false,
    };
    if !verified {
        let body = serde_json::json!({
            "code": "unauthorized",
            "message": "the delivery's X-Hub-Signature-256 is missing or does not verify",
        });
        return (StatusCode::UNAUTHORIZED, Json(body)).into_response();
    }
    let event = headers.get(EVENT_HEADER).and_then(|v| v.to_str().ok());
    // any other event, or a body not of an issue comment, is no command
    let comment = (event == Some(ISSUE_COMMENT))
        .then(|| serde_json::from_slice::<IssueComment>(&body).ok())
        .flatten();
    let Some(comment) = comment else {
        return StatusCode::NO_CONTENT.into_response();
    };
    match take(&hook.ops, &comment).await {
        Ok(true) => StatusCode::ACCEPTED.into_response(),
        Ok(false) => StatusCode::NO_CONTENT.into_response(),
        Err(OpError { code, message }) => {
            let status = match code.as_str() {
                "github_unavailable" => StatusCode::BAD_GATEWAY,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            let body = serde_json::json!({"code": code, "message": message});
            (status, Json(body)).into_response()
        }
    }
}

/// Takes the comment as a command when it is one: whether its reply was
/// recorded now (not ignored, and not delivered before).
async fn take(ops: &Ops, event: &IssueComment) -> Result<bool, OpError> {
    let comment = &event.comment;
    let author = &comment.user.login;
    let line = comment.body.trim_start().lines().next().unwrap_or_default();
    let mut words = line.split_whitespace();
    let ignored = event.action != "created"
        || event.issue.pull_request.is_some()
        || event.sender.login != *author
        || comment.user.kind == "Bot"
        || words.next() != Some("sandcastle")
        || !ops.allowed(author);
    let repo = &event.repository.full_name;
    if ignored || !ops.writes(repo, author).await? {
        return Ok(false);
    }
    let number = event.issue.number;
    let words: Vec<&str> = words.collect();
    let reply = Reply {
        request_id: comment.id.to_string(),
        actor: author.clone(),
        surface: COMMENT_SURFACE.into(),
        basis: format!("{repo}#{number}"),
        command: line.trim().into(),
        issued_at: rfc3339(ops.clock.now()),
        body: format!(
            "> {}\n\n{}",
            shown(line.trim()),
            answer(ops, &words, repo, number)
        ),
        comment: None,
    };
    ops.reply(reply).await
}

/// The longest reply body, in characters: GitHub takes at most 65536.
const MAX_REPLY: usize = 60_000;

/// What the command `words` (after `sandcastle`) of a comment on `repo`'s
/// issue `number` answers, as Markdown.
fn answer(ops: &Ops, words: &[&str], repo: &str, number: u64) -> String {
    const COMMANDS: &str =
        "commands by comment are `sandcastle status [name]` and `sandcastle list`";
    let status = |name: &str| match valid_name(name) {
        true => yaml(
            ops.get(name)
                .map(|r| links::result(&ops.settings.public_url, r)),
        ),
        false => format!(
            "`{}` is not a staging name: `[a-z][a-z0-9-]*`, 2 to 29 characters",
            shown(name)
        ),
    };
    match words {
        [] => format!("No command: {COMMANDS}."),
        ["list"] => yaml(ops.list().map(|stagings| Stagings { stagings })),
        ["list", ..] => "`sandcastle list` takes no argument.".into(),
        ["status"] => {
            let name = repo.rsplit('/').next().unwrap_or(repo);
            let name = format!("{name}-{number}").to_lowercase();
            match valid_name(&name) {
                true => status(&name),
                false => format!(
                    "This issue gives no valid staging name (`{}` is not one): name it, `sandcastle status <name>`.",
                    shown(&name)
                ),
            }
        }
        ["status", name] => status(name),
        ["status", ..] => format!(
            "`sandcastle status` takes at most one name, not {}.",
            words.len() - 1
        ),
        [verb @ ("create" | "destroy"), ..] => format!(
            "`sandcastle {verb}` by comment is not supported yet: use MCP, REST or the CLI; {COMMANDS}."
        ),
        [verb, ..] => format!("`{}` is not a command: {COMMANDS}.", shown(verb)),
    }
}

/// An answer as a YAML block, or a refusal's message and code.
fn yaml<T: serde::Serialize>(answer: Result<T, OpError>) -> String {
    let text = match answer {
        Ok(answer) => serde_yaml::to_string(&answer).unwrap_or_else(|e| e.to_string()),
        Err(OpError { code, message }) => {
            return format!("{} (`{code}`)", message.replace('`', "'"));
        }
    };
    let text = match text.chars().count() > MAX_REPLY {
        true => {
            let cut: String = text.chars().take(MAX_REPLY).collect();
            format!("{cut}\n# cut here: the whole answer is too long for a comment\n")
        }
        false => text,
    };
    format!("```yaml\n{text}```")
}

/// A text of the comment shown in the reply: at most 100 characters, no
/// backticks (it goes in a code span).
fn shown(text: &str) -> String {
    let mut shown: String = text.chars().take(100).collect();
    if shown.len() < text.len() {
        shown.push('…');
    }
    shown.replace('`', "'")
}
