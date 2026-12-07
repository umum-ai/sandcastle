//! Replies to commands by comment (PRD §6.5, §7.5): `replies/<request-id>`.
//!
//! There is one per command a comment gave, its request id the comment's id.
//! It is written before its reply is first attempted and, for a `create` or
//! `destroy`, before the command's receipt (`receipts/<the same id>`): a
//! record whose receipt is missing (a crash between the two) is admitted by
//! `serve`'s pass, and the same delivery again finds the record and admits
//! nothing. It holds the reply's body and, once posted, the reply comment's
//! id. A reply still owed, or whose body changed, is posted or edited by
//! `serve`'s pass ([`Ops::publish`]), never by `sandcastle reconcile` or
//! `converge`, which have no [`IssueComments`].
//!
//! The reply of a `create` or `destroy` follows its seq: each pass computes
//! its body again from the seq's block (`get`'s while the seq is the
//! staging's latest, the block the journal kept for it once a newer seq
//! replaced it, or `superseded`) and edits the same comment when it changed,
//! until it shows the seq's end; then it is never computed or edited again.
//!
//! Each reply is posted with a last line of its own, [`marker`]: a pass that
//! finds a bot's comment ending with it in the issue records that comment
//! instead of posting again (a post whose answer was lost, or a process gone
//! between the post and its record), and an edit whose answer was lost is
//! recognised on the recorded comment, which already shows the body. Within
//! one process the reply's mark keeps the first attempt and the pass from
//! both writing.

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
}

impl Reply {
    /// The record's key under [`REPLIES`] and its comment's [`marker`]: a
    /// comment's id for a command by comment; `request-<request id>` for a
    /// command given over another surface, so that a numeric request id
    /// equal to a comment's id names another record and another comment.
    /// The receipts stay one namespace: both are the command's receipt's id.
    #[must_use]
    pub fn key(&self) -> String {
        if self.surface == COMMENT {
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
    Approve { id: String },
    ApproveConfig { id: String },
    Unlock { name: String, lock: String },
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
fn put(store: &dyn Store, reply: &Reply, generation: u64) -> Result<Option<u64>, StoreError> {
    let value = serde_json::to_vec(reply).expect("a reply serializes");
    match store.put(&reply_key(&reply.key()), &value, generation) {
        Ok(generation) => Ok(Some(generation)),
        Err(StoreError::Conflict(_)) => Ok(None),
        Err(e) => Err(e),
    }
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
mod given;
mod progress;
mod publish;
