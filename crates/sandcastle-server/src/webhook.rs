//! GitHub's webhook endpoint, [`WEBHOOK_PATH`] (PRD §6.5, §11.2): a delivery
//! is taken only when its `X-Hub-Signature-256` verifies over the exact
//! bytes received under the instance's webhook secret; a missing or wrong
//! signature, or an instance without a secret, is refused with 401
//! `{"code": "unauthorized", "message": …}` and nothing is recorded.
//!
//! A taken `pull_request` delivery selects the PR's long-lived roots
//! ([`sandcastle_core::roots`]): 202 when it recorded a new selection, 204
//! when it changed nothing, 502 `github_unavailable` when GitHub could not
//! be read. A taken delivery is a command by comment only when it is an
//! `issue_comment` `created` on an issue or a pull request, sent by the
//! comment's author, who is no bot, whose body starts with the word
//! `sandcastle`, whose author is in `allow` (or, for an approver's command,
//! an approver; for `unlock-root`, anyone, who is refused `not_approver`
//! unless one) and may write to the issue's
//! repository (GitHub's collaborator permission `admin` or `write`). Any
//! other is ignored (204), nothing recorded, as is one whose `created_at`
//! is no RFC 3339 UTC time: that time is the command's `issued_at`, which
//! its receipt keeps and the journal's watermark orders (PRD §7.4). A permission that cannot be
//! read is answered 502 `github_unavailable`, nothing recorded. On a pull
//! request, the PR is read next: a fork's answers every command `fork_pr`
//! and admits nothing; one that cannot be read is answered 502 as a
//! permission is. A command is recorded with its reply
//! ([`sandcastle_core::replies`]) and answered 202; the reply is posted
//! then, or later by `serve`'s pass. An `approve`, `approve-config` or
//! `unlock` runs only after its record is written, once.

use std::sync::Arc;

use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use std::collections::BTreeMap;

use sandcastle_core::{
    ops::{OpError, Ops},
    receipts::Command,
    replies::{Privileged, Reply, shown, yaml},
    staging::{Op, valid_name},
    watermark,
    webhook::{
        EVENT_HEADER, ISSUE_COMMENT, IssueComment, PULL_REQUEST, PullRequest, SIGNATURE_HEADER,
        verifies,
    },
};

use crate::{links, mcp::Stagings};

/// The path GitHub (the stand's fake) delivers webhooks to, under the
/// instance's `public_url`.
pub const WEBHOOK_PATH: &str = "/github/webhook";

/// The surface a command by comment records.
pub const COMMENT_SURFACE: &str = sandcastle_core::replies::COMMENT;

/// The webhook secret, when the instance has one, and the core.
#[derive(Clone)]
pub struct Webhook {
    pub(crate) secret: Option<Arc<str>>,
    pub(crate) ops: Arc<Ops>,
}

pub async fn delivery(State(hook): State<Webhook>, headers: HeaderMap, body: Bytes) -> Response {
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
    let taken = if event == Some(PULL_REQUEST) {
        // a pull request's roots (docs/roots.md)
        let Ok(pull) = serde_json::from_slice::<PullRequest>(&body) else {
            return StatusCode::NO_CONTENT.into_response();
        };
        hook.ops.pull_request_delivered(&pull).await
    } else {
        // any other event, or a body not of an issue comment, is no command
        let comment = (event == Some(ISSUE_COMMENT))
            .then(|| serde_json::from_slice::<IssueComment>(&body).ok())
            .flatten();
        let Some(comment) = comment else {
            return StatusCode::NO_CONTENT.into_response();
        };
        take(&hook.ops, &comment).await
    };
    match taken {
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
    let first = words.next();
    let words: Vec<&str> = words.collect();
    // an approver needs no `allow` for an approver's command, as over REST
    let approvers = matches!(
        words.first(),
        Some(&("approve" | "approve-config" | "unlock" | "apply"))
    );
    // and anyone who may write is told that an `unlock-root` is an approver's
    let allowed = words.first() == Some(&"unlock-root")
        || ops.allowed(author)
        || approvers && ops.approver(author);
    let ignored = event.action != "created"
        || event.sender.login != *author
        || comment.user.kind == "Bot"
        || first != Some("sandcastle")
        || watermark::second(&comment.created_at).is_none()
        || !allowed;
    let repo = &event.repository.full_name;
    if ignored || !ops.writes(repo, author).await? {
        return Ok(false);
    }
    let number = event.issue.number;
    let pull = event.issue.pull_request.is_some();
    // a fork's PR runs nothing, whatever the command
    let fork = pull && ops.fork(repo, number).await?;
    let basis = format!("{repo}#{number}");
    let line = line.trim();
    let quoted = format!("> {}\n\n", shown(line));
    let asked = if fork {
        Asked::Answer(yaml::<()>(Err(OpError {
            code: "fork_pr".into(),
            message: format!(
                "{basis} is a pull request from a fork: commands by comment on fork PRs are not run"
            ),
        })))
    } else {
        answer(ops, &words, repo, number, pull)
    };
    let (body, staging, run) = match asked {
        Asked::Answer(answer) => (quoted + &answer, None, None),
        Asked::Staging(command) => (quoted + "Admitting the command…", Some(command), None),
        Asked::Run(run) => (quoted + "Running the command…", None, Some(run)),
    };
    let reply = Reply {
        request_id: comment.id.to_string(),
        actor: author.clone(),
        surface: COMMENT_SURFACE.into(),
        basis,
        command: line.into(),
        issued_at: comment.created_at.clone(),
        body,
        comment: None,
        ended: staging.is_none() && run.is_none(),
        staging,
        run,
        shown: false,
        holder: None,
        posting: None,
        again: false,
    };
    ops.reply(reply).await
}

/// What a command by comment asks: an answer now, a `create` or
/// `destroy` to admit, or an approver's command to run.
enum Asked {
    Answer(String),
    Staging(Command),
    Run(Privileged),
}

/// What the command `words` (after `sandcastle`) of a comment on `repo`'s
/// issue or (`pull`) pull request `number` asks, its answer as
/// Markdown.
fn answer(ops: &Ops, words: &[&str], repo: &str, number: u64, pull: bool) -> Asked {
    const COMMANDS: &str = "commands by comment are `sandcastle create [name] [svc=ref …]`, \
         `sandcastle destroy [name]`, `sandcastle status [name]`, `sandcastle list`, \
         and for approvers `sandcastle approve <id>`, `sandcastle approve-config <id>`, \
         `sandcastle unlock <name> <lock-id>`, `sandcastle apply <plan-set-id>` and \
         `sandcastle unlock-root <owner/repo> <root>`";
    let this = if pull {
        "This pull request"
    } else {
        "This issue"
    };
    let not_a_name = |name: &str| {
        format!(
            "`{}` is not a staging name: `[a-z][a-z0-9-]*`, 2 to 29 characters",
            shown(name)
        )
    };
    // the name given, else the issue's own: `Err` says what is wrong
    let name = |given: Option<&str>, verb: &str| match given {
        Some(name) if valid_name(name) => Ok(name.to_owned()),
        Some(name) => Err(Asked::Answer(not_a_name(name))),
        None => {
            let name = sandcastle_core::basis::name(repo, number);
            if valid_name(&name) {
                Ok(name)
            } else {
                Err(Asked::Answer(format!(
                    "{this} gives no valid staging name (`{}` is not one): name it, `sandcastle {verb} <name>`.",
                    shown(&name)
                )))
            }
        }
    };
    let status = |given: Option<&str>| match name(given, "status") {
        Ok(name) => yaml(
            ops.get(&name)
                .map(|r| links::result(&ops.settings.public_url, r)),
        ),
        Err(Asked::Answer(answer)) => answer,
        Err(Asked::Staging(_) | Asked::Run(_)) => unreachable!("a name is no command"),
    };
    let staging = |op: Op, given: Option<&str>, overrides| match name(given, verb(op)) {
        Ok(name) => Asked::Staging(Command {
            op,
            name,
            overrides,
            basis: Some(sandcastle_core::basis::Basis {
                repo: repo.into(),
                number,
            }),
            pull,
        }),
        Err(asked) => asked,
    };
    match words {
        [] => Asked::Answer(format!("No command: {COMMANDS}.")),
        ["list"] => Asked::Answer(yaml(ops.list().map(|stagings| Stagings { stagings }))),
        ["list", ..] => Asked::Answer("`sandcastle list` takes no argument.".into()),
        ["status"] => Asked::Answer(status(None)),
        ["status", name] => Asked::Answer(status(Some(name))),
        ["status", ..] => Asked::Answer(format!(
            "`sandcastle status` takes at most one name, not {}.",
            words.len() - 1
        )),
        ["destroy"] => staging(Op::Down, None, BTreeMap::new()),
        ["destroy", name] => staging(Op::Down, Some(name), BTreeMap::new()),
        ["destroy", ..] => Asked::Answer(format!(
            "`sandcastle destroy` takes at most one name, not {}.",
            words.len() - 1
        )),
        ["create", args @ ..] => {
            let (given, refs) = match args {
                [first, refs @ ..] if !first.contains('=') => (Some(*first), refs),
                refs => (None, refs),
            };
            match overrides(ops, refs) {
                Ok(overrides) => staging(Op::Up, given, overrides),
                Err(wrong) => Asked::Answer(wrong),
            }
        }
        ["approve", id] => Asked::Run(Privileged::Approve { id: (*id).into() }),
        ["approve-config", id] => Asked::Run(Privileged::ApproveConfig { id: (*id).into() }),
        ["apply", id] => Asked::Run(Privileged::Apply { id: (*id).into() }),
        ["unlock", name, lock] => Asked::Run(Privileged::Unlock {
            name: (*name).into(),
            lock: (*lock).into(),
        }),
        ["unlock-root", args @ ..] => unlock_root(args, pull),
        [verb @ ("approve" | "approve-config" | "apply"), ..] => Asked::Answer(format!(
            "`sandcastle {verb}` takes one id, not {}: `sandcastle {verb} <id>`.",
            words.len() - 1
        )),
        ["unlock", ..] => Asked::Answer(format!(
            "`sandcastle unlock` takes a name and a lock id, not {} words: `sandcastle unlock <name> <lock-id>`.",
            words.len() - 1
        )),
        [verb, ..] => Asked::Answer(format!("`{}` is not a command: {COMMANDS}.", shown(verb))),
    }
}

/// What `sandcastle unlock-root <args>` asks, on a pull request (`pull`)
/// or an issue.
fn unlock_root(args: &[&str], pull: bool) -> Asked {
    match args {
        _ if !pull => Asked::Answer(
            "`sandcastle unlock-root` is taken on a pull request of the root's repository, not on an issue."
                .into(),
        ),
        [repo, root] => Asked::Run(Privileged::UnlockRoot {
            repo: (*repo).into(),
            root: (*root).into(),
        }),
        _ => Asked::Answer(format!(
            "`sandcastle unlock-root` takes a repository and a root, not {} words: \
             `sandcastle unlock-root <owner/repo> <root>`.",
            args.len()
        )),
    }
}

const fn verb(op: Op) -> &'static str {
    match op {
        Op::Up => "create",
        Op::Down => "destroy",
    }
}

/// The overrides `svc=ref` of a `create` by comment, or what is wrong with
/// them: a word not of that form, a service the config does not have, or one
/// given twice. A ref is a branch, a commit SHA or `#<PR>`, resolved at
/// admission, where what the core refuses is the reply's answer.
fn overrides(ops: &Ops, refs: &[&str]) -> Result<BTreeMap<String, String>, String> {
    const FORM: &str = "`sandcastle create [name] [svc=ref …]`";
    let services = ops.current().ok().flatten();
    let mut overrides = BTreeMap::new();
    for word in refs {
        let pair = word.split_once('=');
        let Some((svc, reference)) = pair.filter(|(s, r)| !s.is_empty() && !r.is_empty()) else {
            return Err(format!(
                "`{}` is not `svc=ref`: {FORM}, a ref being a branch, a commit SHA or `#<PR>`.",
                shown(word)
            ));
        };
        if let Some(config) = &services
            && !config.services.contains_key(svc)
        {
            let known: Vec<&str> = config.services.keys().map(String::as_str).collect();
            return Err(format!(
                "`{}` is no service of the config: its services are {}.",
                shown(svc),
                known.join(", ")
            ));
        }
        if overrides
            .insert(svc.to_owned(), reference.to_owned())
            .is_some()
        {
            return Err(format!("`{}` is given more than once.", shown(svc)));
        }
    }
    Ok(overrides)
}
