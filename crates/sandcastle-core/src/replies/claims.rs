//! The claim of a reply in its record: the one publisher that writes it.

use crate::ops::Ops;

use super::{put, read};

/// The claim this process holds on the reply `id`, released when dropped
/// (also mid-way, its future dropped): the record's holder is cleared if it
/// is still this process.
pub(crate) struct Claim<'a> {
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
    /// reply, another write came first, or its holder lives (another task
    /// of this process, or another process, whatever the time). A holder
    /// the `Executor` cannot tell dead counts as alive.
    pub(crate) async fn claim(&self, id: &str) -> anyhow::Result<Option<Claim<'_>>> {
        let Some((generation, mut reply)) = read(&*self.store, id)? else {
            return Ok(None);
        };
        if let Some(holder) = &reply.holder
            && (*holder == self.me || !matches!(self.executor.alive(holder).await, Ok(false)))
        {
            return Ok(None);
        }
        reply.holder = Some(self.me.clone());
        Ok(put(&*self.store, &reply, generation)?.map(|_| self.claimed(id)))
    }
}
