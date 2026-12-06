//! Replies to commands by comment (PRD §6.5, §7.5): `replies/<request-id>`,
//! one per command a comment gave, its request id the comment's id. It is
//! written before its reply is first attempted and holds the reply's body
//! and, once posted, the reply comment's id; a reply still owed is posted by
//! `serve`'s pass ([`Ops::publish`]), never by `sandcastle reconcile` or
//! `converge`, which have no [`IssueComments`].
//!
//! Each reply is posted with a last line of its own, [`marker`]: a pass that
//! finds a bot's comment ending with it in the issue records that comment
//! instead of posting again (a post whose answer was lost, or a process gone
//! between the post and its record). Within one process the reply's mark
//! keeps the first attempt and the pass from both posting.

use std::{sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};

use crate::{
    ops::{OpError, Ops},
    providers::IssueComments,
    store::{Store, StoreError},
};

pub const REPLIES: &str = "replies/";

/// How long a call to GitHub may go unanswered, on the injected clock.
pub const GITHUB_ANSWER: Duration = Duration::from_secs(10);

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
    /// The reply comment's body, without its [`marker`].
    pub body: String,
    /// The reply comment's id, once posted.
    pub comment: Option<u64>,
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
pub fn marker(id: &str) -> String {
    format!("<!-- sandcastle-reply: {id} -->")
}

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

impl Ops {
    /// The same, reading permissions and writing replies with `comments`
    /// (`serve`'s, with the bot's token).
    pub fn with_comments(mut self, comments: Arc<dyn IssueComments>) -> Self {
        self.comments = Some(comments);
        self
    }

    /// `call` to GitHub, failed once it goes [`GITHUB_ANSWER`] unanswered.
    async fn bounded<T>(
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

    /// Records `reply` under its request id, then posts it; `false` when a
    /// record of that id was there already (the same comment delivered
    /// again), which is left to the pass. A post that fails leaves the reply
    /// owed, for the pass.
    pub async fn reply(&self, reply: Reply) -> Result<bool, OpError> {
        let id = reply.request_id.clone();
        let _mark = self.replying.mark(&id).await;
        let Some(generation) = put(&*self.store, &reply, 0)? else {
            return Ok(false);
        };
        if let Err(e) = self.post(generation, reply, false).await {
            eprintln!("the reply to comment {id}: {e:#}");
        }
        Ok(true)
    }

    /// Posts the owed `reply`, its record at `generation`, and records the
    /// reply comment's id. With `look`, a comment of the issue by this bot
    /// ending with its marker is recorded instead: another bot's never is.
    async fn post(&self, generation: u64, mut reply: Reply, look: bool) -> anyhow::Result<u64> {
        let comments = self.issue_comments()?;
        let (repo, number) = reply.issue()?;
        let marker = marker(&reply.request_id);
        let mut found = None;
        if look {
            let what = format!("the comments of {}", reply.basis);
            let all = self.bounded(&what, comments.comments(repo, number)).await?;
            found = all
                .into_iter()
                .find(|c| c.login == comments.login() && c.body.ends_with(&marker))
                .map(|c| c.id);
        }
        let posted = match found {
            Some(id) => id,
            None => {
                let body = format!("{}\n\n{marker}", reply.body);
                let what = format!("a comment on {}", reply.basis);
                self.bounded(&what, comments.post(repo, number, &body))
                    .await?
            }
        };
        reply.comment = Some(posted);
        // another write first: another process recorded it
        put(&*self.store, &reply, generation)?;
        Ok(posted)
    }

    /// Posts every owed reply that no one in this process is posting, in
    /// `serve`'s background work (at its start and on each tick): one line
    /// per reply posted. A reply that still cannot be posted stays owed.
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
            let (generation, reply) = match read(&*self.store, id) {
                Ok(Some((generation, reply))) if reply.comment.is_none() => (generation, reply),
                Ok(_) => continue,
                Err(e) => {
                    eprintln!("the reply to comment {id}: {e}");
                    continue;
                }
            };
            match self.post(generation, reply, true).await {
                Ok(posted) => done.push(format!("reply to comment {id}: comment {posted}")),
                Err(e) => eprintln!("the reply to comment {id}: {e:#}"),
            }
        }
        done
    }
}
