//! The helpers of an admission: the slots record, the seqs a journal admitted,
//! the end of a seq and what goes on after it, and supersession.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{
    clock::Clock,
    events::{self, Event, What},
    staging::{Approval, Journal, Lease, Op, StagingError, Status, Untrusted, rfc3339},
    store::{Store, StoreError},
    trust,
};

use super::{journal::put, read};

/// The names that hold the slots of `limits.stagings`, each with the seq it
/// took its slot for and the receipts of the admissions that took it: every
/// create of a new or destroyed name adds itself here with compare-and-swap
/// before its journal is written, so two creates racing for the last slot
/// meet on this one record. A name counts until its journal is destroyed at
/// that seq or later; while its journal is absent or still destroyed at an
/// earlier seq, only as long as one of its receipts can be resumed (see
/// [`Ops::held`](super::Ops::held)).
pub(super) const LIVE: &str = "live";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Slot {
    pub(super) seq: u64,
    /// Every receipt whose admission may still write the journal: two
    /// requests for one name share its slot, and neither frees it while
    /// the other is in flight.
    pub(super) receipts: BTreeSet<String>,
}

/// The repositories an execution of the journal's seq reads on GitHub: the
/// admitted config's `repos` for a create or an update, none for a destroy
/// (it runs from its bundles) or for the replay of the pending bundle a dead
/// execution of that seq left (it runs from that bundle, as `Run::up` does).
pub(super) fn reads(journal: &Journal) -> anyhow::Result<Vec<String>> {
    let replay = (journal.pending.as_ref()).is_some_and(|p| p.seq == journal.result.seq);
    Ok(match journal.op {
        Op::Up if !replay => journal.config.config()?.repos,
        Op::Up | Op::Down => Vec::new(),
    })
}

/// The seq the journal records for receipt `id`, if it admitted one.
pub(super) fn admitted(journal: &Journal, id: &str) -> Option<u64> {
    journal
        .receipts
        .iter()
        .find(|(_, r)| *r == id)
        .map(|(seq, _)| *seq)
}

/// Whether the execution `me` holds the staging's lease.
pub(super) fn holds(journal: &Journal, me: &str) -> bool {
    journal.lease.as_ref().and_then(|l| l.holder.as_deref()) == Some(me)
}

/// How an attempt to end a seq went.
pub(super) enum Finish {
    /// The seq ended; the lease is released: the record and the lease it
    /// had.
    Done(Journal, Lease),
    /// A newer seq was admitted first: the record.
    Newer(Journal),
    /// The execution no longer holds the lease: nothing was written.
    Lost,
}

/// Ends `seq` with `outcome` and releases the lease in the same write, only
/// while `seq` is the latest and the execution `me` holds the lease; `mark`
/// adds what the seq waits on. Its events are the caller's to append.
pub(super) fn finish(
    store: &dyn Store,
    name: &str,
    seq: u64,
    me: &str,
    outcome: &Result<Status, StagingError>,
    mark: impl Fn(&mut Journal),
) -> Result<Finish, StoreError> {
    loop {
        let Some((generation, mut journal)) = read(store, name)? else {
            return Ok(Finish::Lost);
        };
        if !holds(&journal, me) {
            return Ok(Finish::Lost);
        }
        if journal.result.seq != seq {
            return Ok(Finish::Newer(journal));
        }
        let lease = journal.lease.take().expect("held");
        end(&mut journal, outcome);
        mark(&mut journal);
        if put(store, name, &journal, generation)? {
            return Ok(Finish::Done(journal, lease));
        }
    }
}

/// Sets the terminal status of the record's seq.
pub(super) fn end(journal: &mut Journal, outcome: &Result<Status, StagingError>) {
    match outcome {
        Ok(status) => {
            journal.result.status = *status;
            match status {
                Status::Destroyed => journal.result.urls.clear(),
                Status::Ready => journal.ready = journal.result.seq,
                _ => {}
            }
        }
        Err(error) => {
            journal.result.status = Status::Failed;
            journal.result.error = Some(error.clone());
        }
    }
}

/// The events that end a seq: its failure, if any, and its terminal status.
pub(super) fn closing(outcome: &Result<Status, StagingError>, at: &str) -> Vec<Event> {
    let mut events = Vec::new();
    let status = match outcome {
        Ok(status) => *status,
        Err(error) => {
            events.push(Event {
                at: at.into(),
                what: What::Failed(error.clone()),
            });
            Status::Failed
        }
    };
    events.push(Event {
        at: at.into(),
        what: What::Finished { status },
    });
    events
}

/// The converging seq of `journal` that no launch has claimed (its admission
/// crashed before the launch), or the seq waiting for approval or needing
/// attention (its execution ended): a newer command ends its log as
/// superseded, as no execution ever will.
pub(super) fn unclaimed(journal: &Journal) -> Option<u64> {
    let waits = journal.result.status.waits();
    (waits && journal.lease.is_none()).then_some(journal.result.seq)
}

/// What a seq waits on when its content is untrusted: the block's
/// `approval` and the digests of its components with their roles.
pub(super) struct Waiting {
    pub(super) approval: Approval,
    pub(super) untrusted: Vec<Untrusted>,
}

/// Turns the seq `seq` waiting for approval on `id` back to converging, once
/// its components are all trusted, with `lease` (none: for a launch to
/// claim, or the lease of the execution that goes on itself). The journal's
/// compare-and-swap lets one of two restarts win: `None` when the seq waits
/// no longer (or not yet), or its components are not all trusted.
pub(super) fn go_on(
    store: &dyn Store,
    clock: &dyn Clock,
    name: &str,
    seq: u64,
    id: &str,
    lease: Option<&Lease>,
) -> Result<Option<Journal>, StoreError> {
    loop {
        let Some((generation, mut journal)) = read(store, name)? else {
            return Ok(None);
        };
        if journal.result.seq != seq || !journal.waits_on(id) || journal.lease.is_some() {
            return Ok(None);
        }
        for u in &journal.untrusted {
            if !trust::trusted(store, &u.digest)? {
                return Ok(None);
            }
        }
        journal.result.status = Status::Converging;
        journal.result.approval = None;
        journal.untrusted.clear();
        journal.lease = lease.cloned();
        if put(store, name, &journal, generation)? {
            let what = What::Trusted { id: id.into() };
            events::append(
                store,
                name,
                seq,
                &[Event {
                    at: rfc3339(clock.now()),
                    what,
                }],
            )?;
            return Ok(Some(journal));
        }
    }
}

/// Turns the seq of `name` waiting for approval back to converging, for a
/// launch to claim, when its components are all trusted now (see [`go_on`]):
/// its seq, or `None`. Approve calls it for every staging after recording
/// trust, and so does every reconciler pass, so an approval that died midway
/// leaves no staging waiting on trusted content.
pub(super) fn go_on_trusted(
    store: &dyn Store,
    clock: &dyn Clock,
    name: &str,
) -> Result<Option<u64>, StoreError> {
    let Some((_, journal)) = read(store, name)? else {
        return Ok(None);
    };
    let Some(waits) = journal
        .result
        .approval
        .filter(|_| journal.result.status == Status::AwaitingApproval)
    else {
        return Ok(None);
    };
    let seq = journal.result.seq;
    Ok(go_on(store, clock, name, seq, &waits.id, None)?.map(|_| seq))
}

/// Ends the log of each seq from `from` up to, not including, `to` with its
/// supersession by the seq after it.
pub(super) fn supersede(
    store: &dyn Store,
    clock: &dyn Clock,
    name: &str,
    from: u64,
    to: u64,
) -> Result<(), StoreError> {
    let at = rfc3339(clock.now());
    for seq in from..to {
        let what = What::Superseded { by: seq + 1 };
        let at = at.clone();
        events::append(store, name, seq, &[Event { at, what }])?;
    }
    Ok(())
}

/// The seq of `journal` still pending (converging, awaiting approval or
/// needing attention), which the next admitted seq supersedes.
pub(super) fn pending(journal: &Journal) -> Option<u64> {
    journal.result.status.waits().then_some(journal.result.seq)
}

/// Marks the receipt that admitted the `pending` seq of `journal`
/// superseded once a newer seq is admitted (PRD §7.4), its answer kept.
// A receipt whose admitter has not stored its answer yet is only written
// again ([`crate::receipts::supersede`]); its settlement reads
// `journal.superseded` and stores it superseded.
pub(super) fn supersede_receipt(
    store: &dyn Store,
    journal: &Journal,
    pending: Option<u64>,
) -> Result<(), StoreError> {
    pending
        .and_then(|seq| journal.receipts.get(&seq))
        .map_or(Ok(()), |id| crate::receipts::supersede(store, id))
}
