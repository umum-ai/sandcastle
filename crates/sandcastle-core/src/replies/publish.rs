//! Recording, moving on and showing replies, and the pass over them.

use crate::{
    faults::fault,
    ops::{self, OpError, Ops},
    providers::Refused,
    receipts::Command,
    store::{Store, StoreError},
};

use super::{
    COMMENT, MAY_NOT_HAVE_RUN, POST_GRACE, Privileged, REPLIES, Reply, marker, put, read, same,
    settle, shown, yaml,
};

impl Ops {
    /// Records `reply` under its request id, claimed by this process
    /// ([`Reply::holder`]), then (a `create` or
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
    pub async fn reply(&self, mut reply: Reply) -> Result<bool, OpError> {
        let id = reply.key();
        reply.holder = Some(self.me.clone());
        if put(&*self.store, &reply, 0)?.is_none() {
            return Ok(false);
        }
        let claim = self.claimed(&id);
        fault!(self.faults, "after-reply-record");
        if let Some(run) = reply.run.clone().filter(|_| !reply.ended) {
            let on = reply.issue().ok();
            let request = format!("{COMMENT}-{}", reply.request_id);
            let answer = (self.privileged(&reply.actor, run, on.as_ref(), &request)).await;
            let Some((generation, mut reply)) = read(&*self.store, &id)? else {
                return Ok(true);
            };
            reply.body = format!("> {}\n\n{answer}", shown(&reply.command));
            reply.ended = true;
            put(&*self.store, &reply, generation)?;
        }
        if let Err(e) = self.move_on(&id, claim, false).await {
            eprintln!("the reply to comment {id}: {e:#}");
        }
        Ok(true)
    }

    /// Moves the reply to comment `id` on, under its claim: a `create` or
    /// `destroy` not admitted yet is admitted, its body computed again from
    /// its seq ([`Ops::progress`]) and recorded when it changed; then a body
    /// the comment does not show yet is posted or edited ([`Ops::show`]).
    /// The line of what it wrote, if anything.
    pub(crate) async fn advance(&self, id: &str, look: bool) -> anyhow::Result<Option<String>> {
        let store = &*self.store;
        let Some((mut generation, mut reply)) = read(store, id)? else {
            return Ok(None);
        };
        if let Some(run) = reply.run.as_ref().filter(|_| !reply.ended) {
            // claimed, never answered: never run again; an apply it admitted
            // answers its admission, an unlock it made its release
            let request = format!("{COMMENT}-{}", reply.request_id);
            let answer = match run {
                Privileged::Apply { id } => {
                    crate::roots::admitted(store, id, &request, &reply.actor)?.map(|a| yaml(Ok(a)))
                }
                Privileged::UnlockRoot { repo, .. } => {
                    let (_, locks) = crate::roots::locks_read(store, repo)?;
                    locks
                        .answer(&reply.actor, &request)
                        .map(|a| yaml(a.given()))
                }
                _ => None,
            };
            let answer = answer.unwrap_or_else(|| MAY_NOT_HAVE_RUN.to_owned());
            reply.body = format!("> {}\n\n{answer}", shown(&reply.command));
            reply.ended = true;
            generation = put(store, &reply, generation)?
                .ok_or_else(|| anyhow::anyhow!("its record changed meanwhile"))?;
        }
        // the head a reply showing a plan set may be shown on
        let mut planned = None;
        if reply.surface == crate::roots::ROOTS {
            // computed again from the PR's record, its latest selection
            let basis = reply.issue()?;
            if let Some((_, pr)) = crate::roots::read(store, &basis)? {
                if pr.approved.as_ref().is_some_and(|a| !a.sets.is_empty()) {
                    planned = Some((basis.clone(), pr.head.clone()));
                }
                let body = crate::roots::reply_body(store, &pr, &basis.repo)?;
                if body != reply.body {
                    (reply.body, reply.shown) = (body, false);
                    generation = put(store, &reply, generation)?
                        .ok_or_else(|| anyhow::anyhow!("its record changed meanwhile"))?;
                }
            }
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
        if reply.shown && reply.posting.is_none() {
            return Ok(None);
        }
        // a push whose delivery has not come shows no plan of the old head,
        // also in an edit retried after GitHub refused it
        if let Some((basis, head)) = planned {
            let live = self
                .snapshot(&basis)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            if live.is_none_or(|(revision, _)| revision.head != head) {
                return Ok(None);
            }
        }
        self.show(generation, reply, look).await
    }

    /// Makes the reply comment show the body of `reply`, its record at
    /// `generation`: posts it when no comment is recorded, else edits the
    /// recorded one; then records the comment and that it shows the body.
    /// With `look`, or a POST whose outcome is unknown, the issue's comments
    /// are read first: without a recorded comment, one by this bot ending
    /// with the reply's marker is recorded (another bot's never is); a
    /// recorded one that already shows the body (an edit whose answer was
    /// lost) is not edited again, and one that is not this bot's comment in
    /// the issue is not edited at all. A POST is recorded as begun before it
    /// is sent; one whose answer was lost and whose comment the issue does
    /// not show is made again only [`POST_GRACE`] after it began: until
    /// then nothing is written (`None`). An edit whose answer was lost is
    /// recorded the same way and looked for until then.
    async fn show(
        &self,
        mut generation: u64,
        mut reply: Reply,
        look: bool,
    ) -> anyhow::Result<Option<String>> {
        let comments = self.issue_comments()?;
        let issue = reply.issue()?;
        let (repo, number) = (issue.repo.as_str(), issue.number);
        let id = reply.key();
        let marker = marker(&id);
        let began = self.clock.now();
        let body = format!("{}\n\n{marker}", reply.body);
        let mut shows = None;
        if look || reply.posting.is_some() {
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
                    (reply.comment, shows, reply.posting) = (Some(c.id), Some(c.body), None);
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
                if reply.posting.is_some_and(|post| began < post + POST_GRACE) {
                    return Ok(None);
                }
                reply.posting = Some(began);
                generation = put(&*self.store, &reply, generation)?
                    .ok_or_else(|| anyhow::anyhow!("its record changed meanwhile"))?;
                let what = format!("a comment on {}", reply.basis);
                let posted = self.bounded(&what, comments.post(repo, number, &body));
                let posted = match posted.await {
                    Ok(posted) => posted,
                    // GitHub's refusal: nothing was posted, a later attempt posts
                    Err(e) if e.downcast_ref::<Refused>().is_some() => {
                        reply.posting = None;
                        settle(&*self.store, &reply, generation)?;
                        return Err(e);
                    }
                    Err(e) => return Err(e),
                };
                (reply.comment, reply.posting) = (Some(posted), None);
                Some(format!("reply to comment {id}: comment {posted}"))
            }
            Some(c) if shows.as_deref().is_some_and(|s| same(s, &body)) => {
                (!reply.shown).then(|| format!("reply to comment {id}: comment {c}"))
            }
            Some(c) => {
                let what = format!("the edit of comment {c} on {}", reply.basis);
                if let Err(e) = self.bounded(&what, comments.edit(repo, c, &body)).await {
                    if e.downcast_ref::<Refused>().is_none() {
                        // GitHub may still make it, over a later one
                        reply.posting = Some(self.clock.now());
                        settle(&*self.store, &reply, generation)?;
                    }
                    return Err(e);
                }
                Some(format!("reply to comment {id}: edited comment {c}"))
            }
        };
        let over = reply.posting.is_some_and(|lost| began >= lost + POST_GRACE);
        if line.is_some() || over {
            reply.posting = reply.posting.filter(|_| !over);
            reply.shown = true;
            settle(&*self.store, &reply, generation)?;
        }
        Ok(line)
    }

    /// Runs the privileged command `run` as `actor`, by the command
    /// `request` (an apply's admission names it), as REST and the CLI do:
    /// its answer as the reply shows it, a YAML block or the refusal.
    async fn privileged(
        &self,
        actor: &str,
        run: Privileged,
        on: Option<&crate::basis::Basis>,
        request: &str,
    ) -> String {
        match run {
            Privileged::Approve { id } => yaml(self.approve_on(actor, &id, on).await),
            Privileged::ApproveConfig { id } => yaml(self.approve_config(actor, &id).await),
            Privileged::Unlock { name, lock } => yaml(self.unlock(actor, &name, &lock).await),
            Privileged::Apply { id } => yaml(self.apply_set(actor, &id, on, request).await),
            Privileged::UnlockRoot { repo, root } => {
                yaml(self.unlock_root(actor, &repo, &root, on, request).await)
            }
        }
    }

    /// Moves on every reply not shown at its end that this process can
    /// claim ([`Reply::holder`]), in `serve`'s background work (at its start
    /// and on each tick) and after `sandcastle reconcile`'s pass: one line
    /// per reply posted or edited. A reply that still cannot be written
    /// stays owed.
    pub async fn publish(&self) -> Vec<String> {
        self.publish_checked().await.0
    }

    /// [`Ops::publish`], and the Store's failure to list the replies, which
    /// left every owed reply unwritten: `sandcastle reconcile` fails its pass
    /// on it, as on any other part the Store kept from its work.
    pub async fn publish_checked(&self) -> (Vec<String>, Option<String>) {
        let mut done = Vec::new();
        if self.comments.is_none() {
            return (done, None);
        }
        let now = crate::staging::rfc3339(self.clock.now());
        // a PR's selection recorded without its reply is owed here
        let failed = crate::roots::owe_replies(&*self.store, &now)
            .err()
            .and_then(|e| {
                eprintln!("root-prs: {e}");
                matches!(e, StoreError::Io(_)).then(|| format!("root-prs: {e}"))
            });
        // shortcut: reads every reply record on each pass; index the owed
        // ones once an instance keeps many thousands of them.
        let keys = match self.store.list(REPLIES) {
            Ok(keys) => keys,
            Err(e) => {
                eprintln!("replies: {e}");
                let failed = matches!(e, StoreError::Io(_)).then(|| format!("replies: {e}"));
                return (done, failed);
            }
        };
        for key in keys {
            let id = &key[REPLIES.len()..];
            // a PR's roots reply never ends: it is owed while not shown
            let owed = read(&*self.store, id).map(|r| {
                r.is_some_and(|(_, r)| {
                    let over = r.ended || r.surface == crate::roots::ROOTS;
                    !(r.shown && over && r.posting.is_none())
                })
            });
            let claim = match owed {
                Ok(true) => self.claim(id).await,
                Ok(false) => continue,
                Err(e) => Err(e.into()),
            };
            let claim = match claim {
                Ok(Some(claim)) => claim,
                Ok(None) => continue,
                Err(e) => {
                    eprintln!("the reply to comment {id}: {e:#}");
                    continue;
                }
            };
            match self.move_on(id, claim, true).await {
                Ok(line) => done.extend(line),
                Err(e) => eprintln!("the reply to comment {id}: {e:#}"),
            }
        }
        (done, failed)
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
