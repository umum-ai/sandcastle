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

use std::{sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};

use crate::{
    faults::fault,
    ops::{self, OpError, Ops, Sender},
    providers::IssueComments,
    receipts::{self, Answer, Command, Receipt},
    staging::Status,
    store::{Store, StoreError},
};

pub const REPLIES: &str = "replies/";

/// How long a call to GitHub may go unanswered, on the injected clock.
pub const GITHUB_ANSWER: Duration = Duration::from_secs(10);

#[must_use]
pub fn reply_key(id: &str) -> String {
    format!("{REPLIES}{id}")
}

/// The record of a command by comment and its reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    /// The comment's id.
    pub request_id: String,
    /// The comment's author.
    pub actor: String,
    /// `comment`.
    pub surface: String,
    /// The issue, `owner/repo#N`.
    pub basis: String,
    /// The comment's command line.
    pub command: String,
    /// RFC3339 UTC, from the injected clock.
    pub issued_at: String,
    /// The body the reply comment is to show, without its [`marker`].
    pub body: String,
    /// The reply comment's id, once posted.
    pub comment: Option<u64>,
    /// With a `create` or `destroy`: the command admitted under the
    /// comment's id, its receipt's.
    pub staging: Option<Command>,
    /// `body` is the reply's last (an answer, a refusal, or its seq's
    /// end): it is never computed again.
    pub ended: bool,
    /// The reply comment shows `body`.
    pub shown: bool,
}

impl Reply {
    /// The issue's repository and number.
    fn issue(&self) -> anyhow::Result<(&str, u64)> {
        let (repo, number) = self.basis.rsplit_once('#').unwrap_or_default();
        let number = number.parse().ok();
        number
            .map(|n| (repo, n))
            .ok_or_else(|| anyhow::anyhow!("the basis {:?} names no issue", self.basis))
    }
}

/// The last line of the reply to the comment `id`.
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
    match store.put(&reply_key(&reply.request_id), &value, generation) {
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
    taken: Option<(String, u64)>,
    /// The staging admitted now, still converging: its execution is
    /// launched once the body (its admission's) is recorded.
    launch: Option<String>,
}

impl Ops {
    /// The same, reading permissions and writing replies with `comments`
    /// (`serve`'s, with the bot's token).
    #[must_use]
    pub fn with_comments(mut self, comments: Arc<dyn IssueComments>) -> Self {
        self.comments = Some(comments);
        self
    }

    /// `call` to GitHub, failed once it goes [`GITHUB_ANSWER`] unanswered.
    pub(crate) async fn bounded<T>(
        &self,
        what: &str,
        call: impl Future<Output = anyhow::Result<T>>,
    ) -> anyhow::Result<T> {
        tokio::select! {
            answer = call => answer,
            () = self.clock.sleep(GITHUB_ANSWER) => {
                anyhow::bail!("{what}: GitHub did not answer within {GITHUB_ANSWER:?}")
            }
        }
    }

    fn issue_comments(&self) -> anyhow::Result<&Arc<dyn IssueComments>> {
        self.comments
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("this instance has no GitHub bot token"))
    }

    /// Whether `login` may write to `repo`: GitHub's collaborator permission
    /// is `admin` or `write`. Refused `github_unavailable` when it cannot be
    /// read.
    ///
    /// # Errors
    ///
    /// An `OpError` coded `github_unavailable` when the permission cannot be
    /// read.
    pub async fn writes(&self, repo: &str, login: &str) -> Result<bool, OpError> {
        let read = async {
            let comments = self.issue_comments()?;
            let what = format!("the permission of {login} on {repo}");
            self.bounded(&what, comments.permission(repo, login)).await
        };
        match read.await {
            Ok(permission) => Ok(matches!(permission.as_str(), "admin" | "write")),
            Err(e) => Err(OpError {
                code: "github_unavailable".into(),
                message: format!("{e:#}"),
            }),
        }
    }

    /// Whether pull request `number` of `repo`, the basis of a comment on
    /// it, is a fork's: read before any answer to the comment. Refused
    /// `github_unavailable` when it cannot be read (GitHub fails, does not
    /// answer in [`GITHUB_ANSWER`], or has no such PR).
    ///
    /// # Errors
    ///
    /// An `OpError` coded `github_unavailable` when the pull request cannot be
    /// read or does not exist.
    pub async fn fork(&self, repo: &str, number: u64) -> Result<bool, OpError> {
        let what = format!("pull request {repo}#{number}");
        let read = self.bounded(&what, self.github.pull_request(repo, number));
        match read.await {
            Ok(Some(head)) => Ok(head.fork),
            Ok(None) => Err(OpError {
                code: "github_unavailable".into(),
                message: format!("{what}: GitHub has no such pull request"),
            }),
            Err(e) => Err(OpError {
                code: "github_unavailable".into(),
                message: format!("{e:#}"),
            }),
        }
    }

    /// Records `reply` under its request id, then (a `create` or
    /// `destroy`) admits its command under the same id and computes its
    /// body, then posts it; `false` when a record of that id was there
    /// already (the same comment delivered again), which is left to the
    /// pass. What fails here (the admission, the post) is left to the pass.
    ///
    /// # Errors
    ///
    /// An `OpError` when the Store fails.
    pub async fn reply(&self, reply: Reply) -> Result<bool, OpError> {
        let id = reply.request_id.clone();
        let _mark = self.replying.mark(&id).await;
        if put(&*self.store, &reply, 0)?.is_none() {
            return Ok(false);
        }
        fault!(self.faults, "after-reply-record");
        if let Err(e) = self.advance(&id, false).await {
            eprintln!("the reply to comment {id}: {e:#}");
        }
        Ok(true)
    }

    /// Moves the reply to comment `id` on, under its mark: a `create` or
    /// `destroy` not admitted yet is admitted, its body computed again from
    /// its seq ([`Ops::progress`]) and recorded when it changed; then a body
    /// the comment does not show yet is posted or edited ([`Ops::show`]).
    /// The line of what it wrote, if anything.
    async fn advance(&self, id: &str, look: bool) -> anyhow::Result<Option<String>> {
        let store = &*self.store;
        let Some((mut generation, mut reply)) = read(store, id)? else {
            return Ok(None);
        };
        if let Some(command) = reply.staging.clone().filter(|_| !reply.ended) {
            let progress = self.progress(&reply, command).await?;
            if progress.body != reply.body || progress.ended {
                reply.shown &= progress.body == reply.body;
                (reply.body, reply.ended) = (progress.body, progress.ended);
                generation = put(store, &reply, generation)?
                    .ok_or_else(|| anyhow::anyhow!("its record changed meanwhile"))?;
            }
            // the reply holds its seq's end now: the journal need not
            if let Some((name, seq)) = progress.taken {
                ops::release(store, &name, seq, id)?;
            }
            // launched only now, so the first body shows the seq under way
            if let Some(name) = progress.launch
                && let Err(e) = self.ensure(&name, &format!("comment request {id}")).await
            {
                eprintln!("the reply to comment {id}: {name}: {e}");
            }
        }
        if reply.shown {
            return Ok(None);
        }
        self.show(generation, reply, look).await.map(Some)
    }

    /// Where the seq of the `create` or `destroy` `command` of `reply`
    /// stands. A command without a receipt, or with one still `received`,
    /// is admitted first ([`Ops::command`]), as its comment's: a refusal is
    /// its reply's end, as is a receipt of that id for another command
    /// (`request_id_reused`). Then its seq's block: the one its admission
    /// wrote, when admitted now; the end its destroy of a destroyed staging
    /// was answered with; `superseded` (naming the seq
    /// after it) once a newer seq superseded it while it waited; the block
    /// the journal kept for it once it ended and a newer seq came; else the
    /// staging's current block, the end once it is `ready`, `failed` or
    /// `destroyed`.
    async fn progress(&self, reply: &Reply, command: Command) -> anyhow::Result<Progress> {
        let id = &reply.request_id;
        let store = &*self.store;
        let (mut launch, mut first) = (None, None);
        let answer = match receipts::read(store, id)? {
            Some((_, r)) if r.command != command => Answer::Refusal {
                code: "request_id_reused".into(),
                message: format!("request id {id} was used for another command"),
            },
            Some((
                _,
                Receipt {
                    answer: Some(answer),
                    ..
                },
            )) => answer,
            _ => {
                let sender = Sender {
                    actor: &reply.actor,
                    surface: &reply.surface,
                    request_id: Some(id),
                    basis: Some(&reply.basis),
                };
                match self.command(&sender, command, false).await {
                    Ok((_, answer, admitted)) => {
                        if let Answer::Handle {
                            name,
                            status: Status::Converging,
                            ..
                        } = &answer
                        {
                            (launch, first) = (Some(name.clone()), admitted);
                        }
                        answer
                    }
                    Err(e) if matches!(e.code.as_str(), "internal" | "admission_in_progress") => {
                        anyhow::bail!("its admission: {e}")
                    }
                    Err(OpError { code, message }) => Answer::Refusal { code, message },
                }
            }
        };
        let quoted = format!("> {}\n\n", shown(&reply.command));
        let ended = |body: String| Progress {
            body: quoted.clone() + &body,
            ended: true,
            taken: None,
            launch: None,
        };
        let (name, seq) = match answer {
            Answer::Refusal { code, message } => {
                return Ok(ended(yaml::<()>(Err(OpError { code, message }))));
            }
            Answer::Handle { name, seq, .. } => (name, seq),
        };
        let Some((_, journal)) = ops::read(store, &name)? else {
            anyhow::bail!("no staging {name}, which seq {seq} was admitted for");
        };
        // admitted now: the first body is the admission's, however far an
        // execution another pass launched has gone since
        let answered = journal.answered.get(id).cloned();
        let (block, end) = match (first, answered, journal.kept.get(&seq)) {
            (Some(first), _, _) => (first, false),
            (None, Some(answered), _) => (answered, true),
            _ if journal.superseded.contains(&seq) => (ops::superseded(&name, seq), true),
            (None, None, Some(kept)) => (kept.clone(), true),
            (None, None, None) if journal.result.seq == seq => {
                let end = !journal.result.status.waits();
                (journal.result, end)
            }
            (None, None, None) => {
                return Ok(ended(format!(
                    "Staging {name} seq {seq} ended before seq {}, and its result was not kept.",
                    journal.result.seq
                )));
            }
        };
        let block = block.under(&self.settings.public_url);
        Ok(Progress {
            body: quoted + &yaml(Ok(block)),
            ended: end,
            taken: end.then_some((name, seq)),
            launch,
        })
    }

    /// Makes the reply comment show the body of `reply`, its record at
    /// `generation`: posts it when no comment is recorded, else edits the
    /// recorded one; then records the comment and that it shows the body.
    /// With `look`, the issue's comments are read first: without a recorded
    /// comment, one by this bot ending with the reply's marker is recorded
    /// (another bot's never is); a recorded one that already shows the body
    /// (an edit whose answer was lost) is not edited again, and one that is
    /// not this bot's comment in the issue is not edited at all.
    async fn show(
        &self,
        mut generation: u64,
        mut reply: Reply,
        look: bool,
    ) -> anyhow::Result<String> {
        let comments = self.issue_comments()?;
        let (repo, number) = reply.issue()?;
        let repo = repo.to_owned();
        let repo = repo.as_str();
        let id = reply.request_id.clone();
        let marker = marker(&id);
        let body = format!("{}\n\n{marker}", reply.body);
        let mut shows = None;
        if look {
            let what = format!("the comments of {}", reply.basis);
            let all = self.bounded(&what, comments.comments(repo, number)).await?;
            let ours = all.into_iter().find(|c| {
                c.login == comments.login()
                    && reply
                        .comment
                        .map_or_else(|| c.body.ends_with(&marker), |recorded| c.id == recorded)
            });
            match (ours, reply.comment) {
                (Some(c), Some(_)) => shows = Some(c.body),
                // recorded before any edit, so that edits go to it alone
                (Some(c), None) => {
                    (reply.comment, shows) = (Some(c.id), Some(c.body));
                    generation = put(&*self.store, &reply, generation)?
                        .ok_or_else(|| anyhow::anyhow!("its record changed meanwhile"))?;
                }
                (None, Some(recorded)) => anyhow::bail!(
                    "its comment {recorded} is not the bot's comment in {}",
                    reply.basis
                ),
                (None, None) => {}
            }
        }
        let line = match reply.comment {
            None => {
                let what = format!("a comment on {}", reply.basis);
                let posted = self
                    .bounded(&what, comments.post(repo, number, &body))
                    .await?;
                reply.comment = Some(posted);
                format!("reply to comment {id}: comment {posted}")
            }
            Some(c) if shows.as_deref().is_some_and(|s| same(s, &body)) => {
                format!("reply to comment {id}: comment {c}")
            }
            Some(c) => {
                let what = format!("the edit of comment {c} on {}", reply.basis);
                self.bounded(&what, comments.edit(repo, c, &body)).await?;
                format!("reply to comment {id}: edited comment {c}")
            }
        };
        reply.shown = true;
        // another write first: another process recorded it
        put(&*self.store, &reply, generation)?;
        Ok(line)
    }

    /// Moves on every reply that no one in this process is moving on, in
    /// `serve`'s background work (at its start and on each tick): one line
    /// per reply posted or edited. A reply that still cannot be written
    /// stays owed.
    pub async fn publish(&self) -> Vec<String> {
        let mut done = Vec::new();
        if self.comments.is_none() {
            return done;
        }
        // shortcut: reads every reply record on each pass; index the owed
        // ones once an instance keeps many thousands of them.
        let keys = match self.store.list(REPLIES) {
            Ok(keys) => keys,
            Err(e) => {
                eprintln!("replies: {e}");
                return done;
            }
        };
        for key in keys {
            let id = &key[REPLIES.len()..];
            let Some(_mark) = self.replying.try_mark(id) else {
                continue;
            };
            match self.advance(id, true).await {
                Ok(line) => done.extend(line),
                Err(e) => eprintln!("the reply to comment {id}: {e:#}"),
            }
        }
        done
    }
}
