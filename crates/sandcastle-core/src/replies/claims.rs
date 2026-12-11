//! The claim of a reply in its record: the one publisher that writes it.

use crate::ops::Ops;

use super::{put, read};

/// The claim this process holds on the reply `id`, released when dropped
/// (also mid-way, its future dropped): the record's holder is cleared if it
/// is still this process.
pub struct Claim<'a> {
    ops: &'a Ops,
    id: String,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let store = &*self.ops.store;
        // shortcut: a release the Store fails leaves the claim to this
        // process until it stops; keep the held ids in the process too if
        // Store failures become common.
        let released = read(store, &self.id).and_then(|record| match record {
            Some((generation, mut reply)) if reply.holder.as_ref() == Some(&self.ops.me) => {
                reply.holder = None;
                put(store, &reply, generation).map(drop)
            }
            _ => Ok(()),
        });
        if let Err(e) = released {
            eprintln!("the reply to comment {}: its release: {e}", self.id);
        }
    }
}

impl Ops {
    /// The claim of a reply whose record this process wrote claimed.
    pub(super) fn claimed(&self, id: &str) -> Claim<'_> {
        Claim {
            ops: self,
            id: id.to_owned(),
        }
    }

    /// Claims the reply `id` for this process: `None` when there is no such
    /// reply, or its holder lives (another task of this process, or another
    /// process, whatever the time), which then goes once more
    /// ([`super::Reply::again`]) when the body may still change. A holder the
    /// `Executor` cannot tell dead counts as alive. An edit a dead one had on
    /// its way may still be made.
    pub(crate) async fn claim(&self, id: &str) -> anyhow::Result<Option<Claim<'_>>> {
        let store = &*self.store;
        loop {
            let Some((generation, mut reply)) = read(store, id)? else {
                return Ok(None);
            };
            if let Some(holder) = &reply.holder {
                if *holder == self.me || !matches!(self.executor.alive(holder).await, Ok(false)) {
                    if reply.again || reply.ended || reply.run.is_some() {
                        return Ok(None);
                    }
                    reply.again = true;
                    if put(store, &reply, generation)?.is_some() {
                        return Ok(None);
                    }
                    continue;
                }
                if reply.comment.is_some() {
                    reply.posting = Some(self.clock.now());
                }
            }
            (reply.holder, reply.again) = (Some(self.me.clone()), false);
            if put(store, &reply, generation)?.is_some() {
                return Ok(Some(self.claimed(id)));
            }
        }
    }

    /// Moves the reply `id` on under `claim` ([`Ops::advance`]), then, the
    /// claim released, once more while another publisher left word that it
    /// found the claim taken, or the record owes another body than the one
    /// GitHub was given: the last line written, or the last attempt's error.
    pub(crate) async fn move_on<'a>(
        &'a self,
        id: &str,
        mut claim: Claim<'a>,
        look: bool,
    ) -> anyhow::Result<Option<String>> {
        let mut written = None;
        loop {
            // boxed: the callers' futures hold this one
            let line = Box::pin(self.advance(id, look)).await;
            // released first: whoever finds it claimed left word before this read
            drop(claim);
            let wrote = matches!(line, Ok(Some(_)));
            let line = line.map(|l| l.or_else(|| written.take()));
            let owed = read(&*self.store, id)?.is_some_and(|(_, r)| r.again || wrote && !r.shown);
            if !owed {
                return line;
            }
            let Some(next) = self.claim(id).await? else {
                return line;
            };
            (claim, written) = (next, line.unwrap_or_default());
        }
    }
}
