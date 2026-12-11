//! Replies to commands by comment (PRD §6.5, §7.5): `replies/<request-id>`.
//!
//! There is one per command a comment gave, its request id the comment's id.
//! It is written before its reply is first attempted and, for a `create` or
//! `destroy`, before the command's receipt (`receipts/<the same id>`): a
//! record whose receipt is missing (a crash between the two) is admitted by
//! a pass, and the same delivery again finds the record and admits nothing.
//! It holds the reply's body and, once posted, the reply comment's id. A
//! reply still owed, or whose body changed, is posted or edited by the pass
//! of `serve` and of `sandcastle reconcile` ([`Ops::publish`]), never by
//! `converge`, which has no [`IssueComments`].
//!
//! The reply of a `create` or `destroy` follows its seq: each pass computes
//! its body again from the seq's block (`get`'s while the seq is the
//! staging's latest, the block the journal kept for it once a newer seq
//! replaced it, or `superseded`) and edits the same comment when it changed,
//! until it shows the seq's end; then it is never computed or edited again.
//!
//! One publisher at a time writes a reply: the one whose process the
//! record's [`Reply::holder`] names. The first attempt writes the record
//! claimed; a pass claims it by a conditional write, and only while no one
//! holds it or its holder is dead (the `Executor` tells, as for a receipt's
//! admitter): a live holder's claim is never taken, however old. The claim
//! is released once the outcome is recorded. A pass that finds a live holder
//! leaves it word ([`Reply::again`]), and the holder, its claim released,
//! moves the reply on once more: so what that pass had to show is shown, by
//! the one or the other ([`Ops::move_on`](crate::ops::Ops)).
//!
//! Each reply is posted with a last line of its own, [`marker`], and its
//! POST is settled before another is made: the record notes when it began
//! ([`Reply::posting`]). GitHub's refusal clears it, and a later attempt
//! posts again; a lost answer (no answer within [`GITHUB_ANSWER`], or a
//! holder dead meanwhile) leaves it: a later attempt reads the issue's
//! comments and records a bot's comment ending with the marker as the reply,
//! and posts again only once [`POST_GRACE`] has passed since the POST began
//! and still none shows it. An edit whose answer was lost is recognised on
//! the recorded comment, which already shows the body; GitHub may also make it
//! later, over a newer one, so every pass reads that comment until
//! [`POST_GRACE`] has passed, and edits it again when it shows another body.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{
    basis::Basis,
    ops::OpError,
    receipts::Command,
    store::{Store, StoreError},
};

pub const REPLIES: &str = "replies/";

/// The surface a command by comment records.
pub const COMMENT: &str = "comment";

/// How long a call to GitHub may go unanswered, on the injected clock.
pub const GITHUB_ANSWER: Duration = Duration::from_secs(10);

/// How long after a POST whose answer was lost no other is made, on the
/// injected clock.
///
/// While the issue shows no comment with the reply's marker, nothing is
/// posted: a comment GitHub made late, or listed late, is found by then.
pub const POST_GRACE: Duration = Duration::from_secs(120);

#[must_use]
pub fn reply_key(id: &str) -> String {
    format!("{REPLIES}{id}")
}

/// The record of a command by comment and its reply, or of a create or
/// destroy given with a basis over MCP, REST or the CLI and its comment on
/// that basis ([`Reply::key`] keeps the two apart).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    /// The comment's id, or the request id of the command given over
    /// another surface.
    pub request_id: String,
    /// The comment's author, or the command's sender.
    pub actor: String,
    /// `comment`, or the command's surface (`mcp`, `api`, `cli`).
    pub surface: String,
    /// The issue or pull request, `owner/repo#N`.
    pub basis: String,
    /// The comment's command line, or the command given, as the reply
    /// quotes it.
    pub command: String,
    /// RFC3339 UTC: the comment's `created_at`, else the injected clock's
    /// time when the record was written; its receipt's too.
    pub issued_at: String,
    /// The body the reply comment is to show, without its [`marker`].
    pub body: String,
    /// The reply comment's id, once posted.
    pub comment: Option<u64>,
    /// With a `create` or `destroy`: the command admitted under the
    /// comment's id, its receipt's.
    pub staging: Option<Command>,
    /// With an `approve`, `approve-config` or `unlock`: the command, run
    /// once after this record is written, its answer then the body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<Privileged>,
    /// `body` is the reply's last (an answer, a refusal, or its seq's
    /// end): it is never computed again.
    pub ended: bool,
    /// The reply comment shows `body`.
    pub shown: bool,
    /// The process ([`crate::ops::Ops::me`]) that alone writes the reply
    /// now; none while no one does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder: Option<String>,
    /// When the POST of the reply comment began, on the injected clock,
    /// while its outcome is unknown; with a [`Reply::comment`], when the
    /// answer of an edit of it was last given up, until [`POST_GRACE`] after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posting: Option<Duration>,
    /// A publisher found the reply claimed since its holder claimed it: the
    /// holder moves it on once more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub again: bool,
}

impl Reply {
    /// The record's key under [`REPLIES`] and its comment's [`marker`]: a
    /// comment's id for a command by comment; a PR's roots reply's id
    /// ([`crate::roots::reply_id`]) for its roots; `request-<request id>` for a
    /// command given over another surface, so that a numeric request id
    /// equal to a comment's id names another record and another comment.
    /// The receipts stay one namespace: both are the command's receipt's id.
    #[must_use]
    pub fn key(&self) -> String {
        if self.surface == COMMENT || self.surface == crate::roots::ROOTS {
            self.request_id.clone()
        } else {
            format!("request-{}", self.request_id)
        }
    }

    /// The issue or pull request the reply is written on.
    fn issue(&self) -> anyhow::Result<Basis> {
        Basis::parse(&self.basis).map_err(|e| anyhow::anyhow!("{e}"))
    }
}

/// An approver's command by comment (PRD §6.5), the core's operation of
/// the same name ([`crate::ops::Ops::approve`],
/// [`crate::ops::Ops::approve_config`], [`crate::ops::Ops::unlock`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Privileged {
    Approve {
        id: String,
    },
    ApproveConfig {
        id: String,
    },
    Unlock {
        name: String,
        lock: String,
    },
    /// An apply of a PR's plan set ([`crate::ops::Ops::apply_set`]).
    Apply {
        id: String,
    },
    /// An unlock of a root ([`crate::ops::Ops::unlock_root`]).
    UnlockRoot {
        repo: String,
        root: String,
    },
}

/// The answer of a privileged command whose record was written and whose
/// answer was not (`serve` stopped in between): it is never run again.
pub const MAY_NOT_HAVE_RUN: &str = "Sandcastle stopped while it ran this command: it may not have run. \
Check its effect (`sandcastle config` for a config, `sandcastle status <name>` or `get` for a staging), \
and repeat it with a new comment if it did not.";

/// The last line of the reply whose [`Reply::key`] is `id` (a comment's id
/// for a command by comment).
#[must_use]
pub fn marker(id: &str) -> String {
    format!("<!-- sandcastle-reply: {id} -->")
}

/// The longest YAML block of a reply, in characters: GitHub takes a body of
/// at most 65536.
const MAX_REPLY: usize = 60_000;

/// An answer as a YAML block, or a refusal's message and code.
pub fn yaml<T: Serialize>(answer: Result<T, OpError>) -> String {
    let text = match answer {
        Ok(answer) => serde_yaml::to_string(&answer).unwrap_or_else(|e| e.to_string()),
        Err(OpError { code, message }) => {
            return format!("{} (`{code}`)", message.replace('`', "'"));
        }
    };
    let text = if text.chars().count() > MAX_REPLY {
        let cut: String = text.chars().take(MAX_REPLY).collect();
        format!("{cut}\n# cut here: the whole answer is too long for a comment\n")
    } else {
        text
    };
    format!("```yaml\n{text}```")
}

/// A text of the comment shown in a reply: at most 100 characters, no
/// backticks (it goes in a code span).
#[must_use]
pub fn shown(text: &str) -> String {
    let mut shown: String = text.chars().take(100).collect();
    if shown.len() < text.len() {
        shown.push('…');
    }
    shown.replace('`', "'")
}

/// The reply of the request `id` with its generation; `None` when there is none.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn read(store: &dyn Store, id: &str) -> Result<Option<(u64, Reply)>, StoreError> {
    let Some(record) = store.get(&reply_key(id))? else {
        return Ok(None);
    };
    let reply = serde_json::from_slice(&record.value)
        .map_err(|e| StoreError::Io(format!("{}: {e}", reply_key(id))))?;
    Ok(Some((record.generation, reply)))
}

/// Writes `reply` if its record is still at `generation` (0: only if
/// absent): its new generation, `None` when another write came first.
pub(crate) fn put(
    store: &dyn Store,
    reply: &Reply,
    generation: u64,
) -> Result<Option<u64>, StoreError> {
    let value = serde_json::to_vec(reply).expect("a reply serializes");
    match store.put(&reply_key(&reply.key()), &value, generation) {
        Ok(generation) => Ok(Some(generation)),
        Err(StoreError::Conflict(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Records on `reply`'s record what its publisher made of the comment:
/// `reply` as it is if the record is still at `generation`, else the comment,
/// and that it shows the body only if that is still the one owed, on the
/// record another wrote meanwhile (a newer body, [`Reply::again`], a claim
/// taken over).
fn settle(store: &dyn Store, reply: &Reply, mut generation: u64) -> Result<(), StoreError> {
    let mut settled = reply.clone();
    while put(store, &settled, generation)?.is_none() {
        let Some((at, now)) = read(store, &reply.key())? else {
            return Ok(());
        };
        generation = at;
        settled = Reply {
            comment: now.comment.or(reply.comment),
            shown: reply.shown && now.body == reply.body,
            posting: if now.holder == reply.holder {
                reply.posting
            } else {
                now.posting
            },
            ..now
        };
    }
    Ok(())
}

/// Whether the comment body GitHub shows is `body`, line endings aside.
fn same(shows: &str, body: &str) -> bool {
    shows.replace("\r\n", "\n").trim_end() == body.trim_end()
}

/// Where a reply's seq stands: its body now, and once it shows the seq's
/// end, the staging and seq whose kept end the journal may drop.
struct Progress {
    body: String,
    ended: bool,
    /// `body` is the command's refusal.
    refused: bool,
    taken: Option<(String, u64)>,
    /// The staging admitted now, still converging: its execution is
    /// launched once the body (its admission's) is recorded.
    launch: Option<String>,
}

mod calls;
mod claims;
mod given;
mod progress;
mod publish;
