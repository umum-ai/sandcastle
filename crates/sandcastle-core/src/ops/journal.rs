//! A staging's journal in the Store: its reads and conditional writes, and the
//! lines its changes write to the event log.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use crate::{
    config::Output,
    control::Current,
    events::{self, Event, Found as AttemptFound, What},
    providers::Attempt,
    staging::{
        Attention, Journal, Lease, Op, Pinned, RESULT_VERSION, ResultBlock, StackPin, Status,
        journal_key, rfc3339,
    },
    store::{Store, StoreError},
};

use super::{OpError, admission::Waiting, errors::err, guards::Ended};

pub fn read(store: &dyn Store, name: &str) -> Result<Option<(u64, Journal)>, StoreError> {
    let Some(record) = store.get(&journal_key(name))? else {
        return Ok(None);
    };
    let journal = serde_json::from_slice(&record.value)
        .map_err(|e| StoreError::Io(format!("journal/{name}: {e}")))?;
    Ok(Some((record.generation, journal)))
}

/// Applies `change` to the record with compare-and-swap, again on a conflict.
pub(super) fn update(
    store: &dyn Store,
    name: &str,
    mut change: impl FnMut(&mut Journal),
) -> Result<Journal, StoreError> {
    loop {
        let (generation, mut journal) =
            read(store, name)?.ok_or_else(|| StoreError::Io(format!("journal/{name} is gone")))?;
        change(&mut journal);
        let value = serde_json::to_vec(&journal).expect("a journal serializes");
        match store.put(&journal_key(name), &value, generation) {
            Ok(_) => return Ok(journal),
            Err(StoreError::Conflict(_)) => {}
            Err(e) => return Err(e),
        }
    }
}

/// Drops what the journal of `name` keeps for the reply to comment `id`
/// of `seq` (the end its destroy of a destroyed staging was answered with,
/// else the seq's mark and kept end), once the reply holds that end itself.
pub fn release(store: &dyn Store, name: &str, seq: u64, id: &str) -> Result<(), StoreError> {
    let Some((_, journal)) = read(store, name)? else {
        return Ok(());
    };
    let answered = journal.answered.contains_key(id);
    if answered || journal.commented.contains(&seq) || journal.kept.contains_key(&seq) {
        update(store, name, |j| {
            if answered {
                j.answered.remove(id);
            } else {
                j.commented.remove(&seq);
                j.kept.remove(&seq);
            }
        })?;
    }
    Ok(())
}

/// Writes `journal` if the record is still at `generation`; `false` when
/// another write came first.
pub(super) fn put(
    store: &dyn Store,
    name: &str,
    journal: &Journal,
    generation: u64,
) -> Result<bool, StoreError> {
    let value = serde_json::to_vec(journal).expect("a journal serializes");
    match store.put(&journal_key(name), &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

impl Journal {
    /// Turns the record into the next seq with `op`; a seq still converging,
    /// or waiting on a human, is superseded by it.
    pub(super) fn next(&mut self, op: Op, config: Current) {
        let ended = self.result.clone();
        self.keep(&ended);
        if self.result.status.waits() {
            self.superseded.insert(self.result.seq);
        }
        self.result.seq += 1;
        self.result.status = Status::Converging;
        self.result.error = None;
        self.result.approval = None;
        self.result.attention = None;
        (self.foreign, self.unlocked) = (None, None);
        self.untrusted.clear();
        self.result.phases.clear();
        self.result.builds.clear();
        self.image_builder = None;
        self.op = op;
        self.config = config;
    }

    /// Past its `expires_at`, terminal, not destroyed, and its create has not
    /// had its automatic `down` yet. A converging staging waits until it is
    /// terminal; one waiting for approval expires as it waits; one that
    /// needs attention never does: it waits for an approver.
    pub(super) fn expired_at(&self, now: Duration) -> bool {
        now >= self.expires && self.down_due()
    }

    /// Terminal, not destroyed, and its create has not had its automatic
    /// `down` yet (of expiry or of a closed basis: one per create).
    pub(super) const fn down_due(&self) -> bool {
        !self.expired
            && matches!(
                self.result.status,
                Status::Ready | Status::Failed | Status::AwaitingApproval
            )
    }

    /// Not destroyed, not on its way down, not waiting for an approver, and
    /// its create has not had its automatic `down` yet: unlike expiry, a
    /// create still converging is downed at once (its seq is superseded), so
    /// a build spanning passes does not outlive its closed basis.
    pub(super) const fn close_due(&self) -> bool {
        !self.expired
            && match self.result.status {
                Status::Converging => matches!(self.op, Op::Up),
                _ => self.down_due(),
            }
    }

    /// The refusal of a command from `actor`, no approver, while the seq
    /// waits on a human: an approver must act.
    pub(super) fn needs_approver(&self, actor: &str) -> OpError {
        let name = &self.result.name;
        // Decided from the journal alone: what the seq stopped on, as
        // recorded then, which may since have changed.
        let outside = self.result.attention.as_ref().map(|a| &a.resources);
        let what = match (&self.foreign, outside) {
            (Some(lock), _) => format!(
                "its seq stopped on the lock {} of {} on its IaC state, as recorded then: an approver runs `unlock {name} {}` once that holder is done, or sends an update or a destroy, which reads the lock again",
                lock.id, lock.holder, lock.id
            ),
            (None, Some(resources)) if !resources.is_empty() => format!(
                "containers labelled with it are outside its IaC state ({}): each is imported (its `import` in attention) or removed, and an approver sends an update or a destroy, which checks again",
                resources
                    .iter()
                    .map(|r| format!("{} {}", r.name, r.id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            _ => "an approver sends an update or a destroy".into(),
        };
        err(
            "approver_required",
            format!(
                "staging {name} seq {} needs attention, and {actor} is no approver: an approver must act; {what}",
                self.result.seq
            ),
        )
    }

    /// Whether the seq waits for approval on the manifest `id`.
    pub(super) fn waits_on(&self, id: &str) -> bool {
        self.result.status == Status::AwaitingApproval
            && self.result.approval.as_ref().is_some_and(|a| a.id == id)
    }
}

/// The journal of seq `0` of `name`, `Destroyed`, before an admission sets
/// what it carries over from the prior one.
pub(super) fn fresh_journal(
    name: &str,
    basis: Option<&str>,
    composition: &BTreeMap<String, Pinned>,
    stack: &StackPin,
    expires: Duration,
    approved: &Current,
) -> Journal {
    Journal {
        image_builder: None,
        result: ResultBlock {
            version: RESULT_VERSION.into(),
            name: name.into(),
            seq: 0,
            status: Status::Destroyed,
            superseded_by: None,
            basis: basis.map(str::to_owned),
            composition: composition.clone(),
            urls: BTreeMap::new(),
            phases: BTreeMap::new(),
            builds: BTreeMap::new(),
            error: None,
            approval: None,
            attention: None,
            expires_at: rfc3339(expires),
        },
        op: Op::Up,
        stack: stack.clone(),
        expires,
        expired: false,
        bundles: Vec::new(),
        good: None,
        lease: None,
        pending: None,
        locker: None,
        foreign: None,
        unlocked: None,
        superseded: BTreeSet::new(),
        receipts: BTreeMap::new(),
        commented: BTreeSet::new(),
        kept: BTreeMap::new(),
        answered: BTreeMap::new(),
        created: 0,
        ready: 0,
        untrusted: Vec::new(),
        config: approved.clone(),
        watermark: crate::watermark::Watermark::default(),
    }
}

/// The start of `lease` and how it `ended`, logged in its seq: a dead
/// holder's or a lost start's; a start never launched logs nothing.
pub(super) fn log_ended(
    store: &dyn Store,
    name: &str,
    lease: &Lease,
    ended: &Ended,
    at: &str,
) -> Result<(), OpError> {
    let start = lease.start;
    let what = match ended {
        Ended::Dead(holder) => What::DeadHolder {
            start,
            holder: holder.clone(),
        },
        Ended::Lost => What::LostStart { start },
        Ended::Unlaunched => return Ok(()),
    };
    events::started(store, name, lease.seq, start, &lease.by, at)?;
    events::once(store, name, lease.seq, &what, at)?;
    Ok(())
}

/// What `ensure` found of the lease of the current `seq`, for its line.
pub(super) fn found(ended: Option<&(Lease, Ended)>, seq: u64) -> String {
    match ended {
        None => "no execution holds it".to_owned(),
        Some((lease, holder)) => {
            let of = if lease.seq == seq {
                format!("start {}", lease.start)
            } else {
                format!("start {} of seq {}", lease.start, lease.seq)
            };
            match holder {
                Ended::Dead(holder) => format!("holder {holder} of {of} is dead"),
                Ended::Lost => format!("{of} was lost before anyone recorded it"),
                Ended::Unlaunched => format!("{of} was never launched"),
            }
        }
    }
}

/// What `seq` waits on, an approval or an approver's attention, logged.
pub(super) fn log_wait(
    store: &dyn Store,
    name: &str,
    seq: u64,
    waiting: Option<&Waiting>,
    attention: Option<&Attention>,
    at: &str,
) -> Result<(), StoreError> {
    let what = match (waiting, attention) {
        (Some(w), _) => What::AwaitingApproval(w.approval.clone()),
        (_, Some(a)) => What::NeedsAttention(a.clone()),
        _ => return Ok(()),
    };
    events::append(
        store,
        name,
        seq,
        &[Event {
            at: at.to_owned(),
            what,
        }],
    )
}

/// The event of a claim of `holder`'s `attempt` taken over, with what was
/// `found` of it and what the taker does next.
pub(super) fn claim_taken(
    svc: &str,
    key: &str,
    attempt: &str,
    holder: &str,
    output: Output,
    found: &Attempt,
) -> What {
    let artifact = match output {
        Output::Image => "image",
        Output::Assets => "asset bundle",
    };
    let (kind, then) = match found {
        Attempt::Running => (AttemptFound::Running, "waits for it".to_owned()),
        Attempt::Finished { .. } => (AttemptFound::Finished, format!("indexes its {artifact}")),
        Attempt::Absent => (AttemptFound::Absent, "builds again".to_owned()),
    };
    What::ClaimTaken {
        service: svc.into(),
        key: key.into(),
        attempt: attempt.into(),
        holder: holder.into(),
        found: kind,
        then,
    }
}

pub(super) const fn secs(d: Duration) -> u64 {
    d.as_secs()
}

pub(super) fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}
