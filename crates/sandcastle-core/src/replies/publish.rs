//! Recording, moving on and showing replies, and `serve`'s pass over them.

use crate::{
    faults::fault,
    ops::{self, OpError, Ops},
    receipts::Command,
    store::{Store, StoreError},
};

use super::{
    COMMENT, MAY_NOT_HAVE_RUN, Privileged, REPLIES, Reply, marker, put, read, same, shown, yaml,
};

impl Ops {
    /// Records `reply` under its request id, then (a `create` or
    /// `destroy`) admits its command under the same id and computes its
    /// body, or (an `approve`, `approve-config` or `unlock`) runs it and
    /// records its answer, then posts it; `false` when a record of that id
    /// was there already (the same comment delivered again), which is left
    /// to the pass and runs nothing again. What fails here (the admission,
    /// the post) is left to the pass.
    ///
    /// # Errors
    ///
    /// An `OpError` when the Store fails.
    pub async fn reply(&self, reply: Reply) -> Result<bool, OpError> {
        let id = reply.key();
        let _mark = self.replying.mark(&id).await;
        if put(&*self.store, &reply, 0)?.is_none() {
            return Ok(false);
        }
        fault!(self.faults, "after-reply-record");
        if let Some(run) = reply.run.clone().filter(|_| !reply.ended) {
            let answer = self.privileged(&reply.actor, run).await;
            let Some((generation, mut reply)) = read(&*self.store, &id)? else {
                return Ok(true);
            };
            reply.body = format!("> {}\n\n{answer}", shown(&reply.command));
            reply.ended = true;
            put(&*self.store, &reply, generation)?;
        }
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
    pub(super) async fn advance(&self, id: &str, look: bool) -> anyhow::Result<Option<String>> {
        let store = &*self.store;
        let Some((mut generation, mut reply)) = read(store, id)? else {
            return Ok(None);
        };
        if reply.run.is_some() && !reply.ended {
            // claimed, never answered: never run again
            reply.body = format!("> {}\n\n{MAY_NOT_HAVE_RUN}", shown(&reply.command));
            reply.ended = true;
            generation = put(store, &reply, generation)?
                .ok_or_else(|| anyhow::anyhow!("its record changed meanwhile"))?;
        }
        if let Some(command) = reply.staging.clone().filter(|_| !reply.ended) {
            let progress = self.progress(&reply, command.clone()).await?;
            if progress.body != reply.body || progress.ended {
                reply.shown &= progress.body == reply.body;
                // a refused command given over another surface writes no
                // comment: its answer is the refusal
                reply.shown |= progress.refused && reply.surface != COMMENT;
                (reply.body, reply.ended) = (progress.body, progress.ended);
                generation = put(store, &reply, generation)?
                    .ok_or_else(|| anyhow::anyhow!("its record changed meanwhile"))?;
            }
            // the reply holds its seq's end now: the journal need not, once
            // the other reply following the same receipt holds it too
            if let Some((name, seq)) = progress.taken
                && !sibling_owes(store, &reply, &command)?
            {
                ops::release(store, &name, seq, &reply.request_id)?;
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
        let issue = reply.issue()?;
        let (repo, number) = (issue.repo.as_str(), issue.number);
        let id = reply.key();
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

    /// Runs the privileged command `run` as `actor`, as REST and the CLI do:
    /// its answer as the reply shows it, a YAML block or the refusal.
    async fn privileged(&self, actor: &str, run: Privileged) -> String {
        match run {
            Privileged::Approve { id } => yaml(self.approve(actor, &id).await),
            Privileged::ApproveConfig { id } => yaml(self.approve_config(actor, &id).await),
            Privileged::Unlock { name, lock } => yaml(self.unlock(actor, &name, &lock).await),
        }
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

/// Whether the other record of `reply`'s request id still waits for the
/// end of `command`'s seq: a comment's id and a request id given over
/// another surface share the receipts' namespace, so a comment and a
/// command given with a basis may follow one seq, each in its own record
/// ([`Reply::key`]). The one of the two that ends last releases the end:
/// each writes its own end before it reads the other's, so one of them sees
/// both. A sibling of another command never takes this end (it is refused
/// `request_id_reused`), so it owes nothing.
fn sibling_owes(store: &dyn Store, reply: &Reply, command: &Command) -> Result<bool, StoreError> {
    Ok(sibling(store, reply)?
        .is_some_and(|r| !r.ended && r.staging.is_some_and(|c| c.same(command))))
}

/// The end the other record of `reply`'s request id shows, without its
/// quote, once it ended on `command`'s seq: the receipt's answer, shared.
pub(super) fn sibling_end(
    store: &dyn Store,
    reply: &Reply,
    command: &Command,
) -> Result<Option<String>, StoreError> {
    let Some(other) = sibling(store, reply)? else {
        return Ok(None);
    };
    let ours = other.ended && other.staging.as_ref().is_some_and(|c| c.same(command));
    let quote = format!("> {}\n\n", shown(&other.command));
    Ok(ours
        .then(|| other.body.strip_prefix(&quote).map(str::to_owned))
        .flatten())
}

/// The other record of `reply`'s request id, if there is one.
fn sibling(store: &dyn Store, reply: &Reply) -> Result<Option<Reply>, StoreError> {
    let other = Reply {
        surface: if reply.surface == COMMENT {
            "api".into()
        } else {
            COMMENT.into()
        },
        ..reply.clone()
    };
    Ok(read(store, &other.key())?.map(|(_, r)| r))
}
