//! Recording, moving on and showing replies, and `serve`'s pass over them.

use crate::{
    faults::fault,
    ops::{self, OpError, Ops},
};

use super::{REPLIES, Reply, marker, put, read, same};

impl Ops {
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
