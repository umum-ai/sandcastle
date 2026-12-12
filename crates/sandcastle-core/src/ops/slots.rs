//! The slots of `limits.stagings` and the launch of the execution a staging
//! needs.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use crate::{
    events::{self, Event, What},
    faults::fault,
    providers::Launch as Launched,
    receipts,
    staging::{Journal, Lease, StagingError, Status, rfc3339},
    store::StoreError,
};

use super::{
    MAX_STARTS, OpError, Ops,
    admission::{LIVE, Slot, closing, end, reads, supersede},
    errors::err,
    guards::{Ended, Found},
    journal::{found, log_ended, millis, put, update},
    read,
};

impl Ops {
    /// Whether the execution or process `id` lives.
    pub(super) async fn lives(&self, id: &str) -> Result<bool, OpError> {
        self.executor
            .alive(id)
            .await
            .map_err(|e| err("internal", format!("the liveness of {id}: {e:#}")))
    }

    /// The reservations of `limits.stagings` and the record's generation.
    fn slots(&self) -> Result<(u64, BTreeMap<String, Slot>), OpError> {
        Ok(match self.store.get(LIVE)? {
            None => (0, BTreeMap::new()),
            Some(r) => (
                r.generation,
                serde_json::from_slice(&r.value)
                    .map_err(|e| err("internal", format!("{LIVE}: {e}")))?,
            ),
        })
    }

    /// Whether the reservation of `name` still holds its slot: while its
    /// receipt can be resumed (an admission in flight, or one a crash left
    /// `received`), and once admitted until its journal is destroyed at its
    /// seq or later. The receipt is read first: an admission writes the
    /// journal before it answers the receipt.
    fn held(&self, name: &str, slot: &Slot) -> Result<bool, OpError> {
        for id in &slot.receipts {
            if self.resumable(id)? {
                return Ok(true);
            }
        }
        Ok(read(&*self.store, name)?
            .is_some_and(|(_, j)| j.result.seq >= slot.seq && j.result.status != Status::Destroyed))
    }

    /// Whether receipt `id` has no answer yet: its admission is in flight, or
    /// a crash left it for the next pass.
    fn resumable(&self, id: &str) -> Result<bool, OpError> {
        Ok(receipts::read(&*self.store, id)?.is_some_and(|(_, r)| r.answer.is_none()))
    }

    /// Takes a slot of `limits.stagings` for a new or destroyed name by
    /// receipt `id`, or refuses it while every slot is held. A reservation
    /// its name already has (this receipt's before a crash, or another
    /// request's for the same name) is shared, and counts once.
    pub(super) fn reserve(&self, name: &str, seq: u64, id: &str) -> Result<(), OpError> {
        let limit = self.config()?.limits.stagings;
        loop {
            let (generation, slots) = self.slots()?;
            // A stale request retrying never lowers a newer reservation of
            // its name: the slot stays held until the journal is destroyed
            // at the highest seq taken for it. The receipts answered since
            // hold it no more.
            let mut mine = Slot {
                seq,
                receipts: BTreeSet::from([id.to_owned()]),
            };
            if let Some(taken) = slots.get(name) {
                mine.seq = mine.seq.max(taken.seq);
                for other in &taken.receipts {
                    if self.resumable(other)? {
                        mine.receipts.insert(other.clone());
                    }
                }
            }
            let mut live = BTreeMap::new();
            for (other, slot) in slots.into_iter().filter(|(n, _)| n != name) {
                if self.held(&other, &slot)? {
                    live.insert(other, slot);
                }
            }
            if live.len() >= limit {
                return Err(err(
                    "staging_limit",
                    format!(
                        "{} stagings are live, the staging limit (limits.stagings) is {limit}: destroy one, or update a live one",
                        live.len()
                    ),
                ));
            }
            live.insert(name.to_owned(), mine);
            let value = serde_json::to_vec(&live).expect("a map of names serializes");
            match self.store.put(LIVE, &value, generation) {
                Ok(_) => return Ok(()),
                Err(StoreError::Conflict(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Returns the reservations no admitted seq and no resumable receipt
    /// holds, so that their capacity serves another name.
    pub(super) fn sweep(&self) -> Result<Vec<String>, OpError> {
        loop {
            let (generation, slots) = self.slots()?;
            let mut live = BTreeMap::new();
            for (name, slot) in &slots {
                if self.held(name, slot)? {
                    live.insert(name.clone(), slot.clone());
                }
            }
            if live.len() == slots.len() {
                return Ok(Vec::new());
            }
            let value = serde_json::to_vec(&live).expect("a map of names serializes");
            match self.store.put(LIVE, &value, generation) {
                Ok(_) => {
                    let freed = slots.into_keys().filter(|n| !live.contains_key(n));
                    return Ok(freed.collect());
                }
                Err(StoreError::Conflict(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Admission and reconciliation both start work here when the latest
    /// seq is converging and no live execution holds its lease.
    /// The lease is claimed by this process with the
    /// start's number and a launch key before the launch, so that launchers
    /// meeting on it launch one execution; the launch then records the
    /// execution's id in it, unless the execution took it first. A claim
    /// without a holder is in flight while its launcher lives; once that
    /// one is dead, an execution found by its key is recorded while it
    /// lives and replaced as a dead holder once dead (its start logged
    /// then, if no one did). With none, a launch the executor marked as
    /// begun is a lost start, counted and logged as a dead holder is; one
    /// never begun is claimed again as the same start. A dead holder or a
    /// lost start is
    /// replaced by the next start of the seq, the first when it counted an
    /// older seq; when the last start of a seq is dead the seq ends
    /// `failed`. A lease left on a terminal staging is cleared. A failed
    /// launch ends its seq at `start`; when newer commands came meanwhile it
    /// hands over to the newest. A start it launches names `by` as its
    /// launcher. Returns what it did, as a line of `sandcastle reconcile`'s
    /// output (`seq 1: holder … of start 1 is dead; launched start 2`), or
    /// `None` when there was nothing to do.
    pub(crate) async fn ensure(&self, name: &str, by: &str) -> Result<Option<String>, OpError> {
        let store = &*self.store;
        loop {
            let Some((generation, mut journal)) = read(store, name)? else {
                return Ok(None);
            };
            let seq = journal.result.seq;
            // The lease that ended, and whether its execution used its start.
            let ended = match journal.lease.clone() {
                None => None,
                Some(lease) => match self.find(&lease).await? {
                    Found::Live => return Ok(None),
                    Found::Unrecorded(id) => {
                        journal.lease.as_mut().expect("read").holder = Some(id.clone());
                        if put(store, name, &journal, generation)? {
                            let at = rfc3339(self.clock.now());
                            let (s, start) = (lease.seq, lease.start);
                            events::started(store, name, s, start, &lease.by, &at)?;
                            return Ok(Some(format!(
                                "seq {s}: recorded the live execution {id} of start {start}, \
                                 which its dead launcher had not"
                            )));
                        }
                        continue;
                    }
                    Found::Dead(holder) => Some((lease, Ended::Dead(holder))),
                    Found::Lost => Some((lease, Ended::Lost)),
                    Found::Unlaunched => Some((lease, Ended::Unlaunched)),
                },
            };
            if journal.result.status.is_terminal() {
                if ended.is_none() {
                    return Ok(None);
                }
                journal.lease = None;
                if put(store, name, &journal, generation)? {
                    return Ok(Some(format!(
                        "seq {seq} has ended: cleared the lease its execution left"
                    )));
                }
                continue;
            }
            let at = rfc3339(self.clock.now());
            // A dead execution's start (whoever recorded it may have died
            // before logging it) and its death are logged in its seq before
            // its lease is replaced: a pass that dies here leaves the lease,
            // the evidence, to the next one, which logs what is missing.
            // A lost start is logged the same way: its start, then its end.
            if let Some((lease, how)) = &ended {
                log_ended(store, name, lease, how, &at)?;
            }
            let start = match &ended {
                Some((lease, how)) if lease.seq == seq => {
                    lease.start + u32::from(!matches!(how, Ended::Unlaunched))
                }
                _ => 1,
            };
            let found = found(ended.as_ref(), seq);
            if start > MAX_STARTS {
                let fault = ended.as_ref().and_then(|(lease, _)| lease.fault.as_deref());
                let failed = Err(starts_used_up(seq, fault));
                journal.lease = None;
                end(&mut journal, &failed);
                if put(store, name, &journal, generation)? {
                    events::append(store, name, seq, &closing(&failed, &at))?;
                    return Ok(Some(format!(
                        "seq {seq}: {found}; it was the last start, the seq ends failed"
                    )));
                }
                continue;
            }
            let repos = reads(&journal)
                .map_err(|e| err("internal", format!("the config of seq {seq}: {e:#}")))?;
            let claim = Lease {
                first: ended
                    .as_ref()
                    .filter(|(l, _)| l.seq == seq)
                    .map_or_else(|| self.clock.now(), |(l, _)| l.first),
                holder: None,
                launcher: self.me.clone(),
                by: by.into(),
                key: format!("{name}.{seq}.{start}.{}", receipts::new_request_id()?),
                seq,
                start,
                renewed: None,
                fault: None,
            };
            let _launch = self.launching.begin(&claim.key);
            journal.lease = Some(claim.clone());
            if !put(store, name, &journal, generation)? {
                continue;
            }
            // An ended lease's own seq and those admitted after it end here.
            if let Some((lease, _)) = ended.as_ref().filter(|(l, _)| l.seq < seq) {
                supersede(store, &*self.clock, name, lease.seq, seq)?;
            }
            fault!(self.faults, "after-claim");
            if let Some(launched) = self.launch(name, &claim, &repos).await? {
                return Ok(Some(format!("seq {seq}: {found}; {launched}")));
            }
        }
    }

    /// What became of the execution of `lease` (see [`Found`]).
    async fn find(&self, lease: &Lease) -> Result<Found, OpError> {
        if let Some(id) = &lease.holder {
            // renewed within the window: alive, whatever the Executor reports
            let now = self.clock.now();
            let fresh = lease
                .renewed
                .is_some_and(|at| now < Duration::from_secs(at) + super::LEASE_LIVENESS);
            return Ok(if fresh || self.lives(id).await? {
                Found::Live
            } else {
                Found::Dead(id.clone())
            });
        }
        let in_flight = if lease.launcher == self.me {
            self.launching.contains(&lease.key)
        } else {
            self.lives(&lease.launcher).await?
        };
        if in_flight {
            return Ok(Found::Live);
        }
        let found = self.executor.launched(&lease.key).await.map_err(|e| {
            err(
                "internal",
                format!("the execution launched as {}: {e:#}", lease.key),
            )
        })?;
        Ok(match found {
            Launched::NotBegun => Found::Unlaunched,
            Launched::Lost => Found::Lost,
            Launched::Execution(id) if self.lives(&id).await? => Found::Unrecorded(id),
            Launched::Execution(id) => Found::Dead(id),
        })
    }

    /// Launches the execution of `claim`, records its id in the lease (unless
    /// the execution took the lease first) and logs its start, unless one
    /// logged it already ([`events::started`]). Its attempt is a `start` step in the events log only
    /// when it fails: a started execution logs its own steps. A failed
    /// launch ends its seq at `start` while that seq is the latest; with a
    /// newer seq it releases the claim and returns `None`, for the caller to
    /// launch for the newest. A claim replaced meanwhile changes nothing.
    /// Otherwise it returns what became of the launch.
    async fn launch(
        &self,
        name: &str,
        claim: &Lease,
        repos: &[String],
    ) -> Result<Option<String>, OpError> {
        let store = &*self.store;
        let seq = claim.seq;
        let mine = |j: &Journal| j.lease.as_ref().is_some_and(|l| l.key == claim.key);
        let started = self.clock.now();
        let limits = self
            .current()?
            .map_or_else(crate::config::Limits::default, |c| c.limits.clone());
        let launch = self.executor.start(name, seq, &claim.key, repos, &limits);
        let e = match launch.await {
            Ok(id) => {
                fault!(self.faults, "after-launch");
                let launched = format!("launched start {}", claim.start);
                let record = || -> Result<(), OpError> {
                    let mut held = false;
                    update(store, name, |j| {
                        held = false;
                        if let Some(lease) = j.lease.as_mut().filter(|l| l.key == claim.key) {
                            lease.holder.get_or_insert_with(|| id.clone());
                            held = true;
                        }
                    })?;
                    // Also when the execution recorded itself first: it may
                    // have died before logging its start.
                    if held {
                        let at = rfc3339(self.clock.now());
                        events::started(store, name, seq, claim.start, &claim.by, &at)?;
                    }
                    Ok(())
                };
                // The start runs whatever its records do: a failed write is
                // reported and the pass still says it launched the start
                // (the execution records itself and logs its start too).
                if let Err(e) = record() {
                    eprintln!("{name} seq {seq}: {launched}, but recording it failed: {e}");
                }
                return Ok(Some(launched));
            }
            Err(e) => e,
        };
        let failed_launch = Some(format!("the launch of start {} failed: {e:#}", claim.start));
        let ended = self.clock.now();
        let step = || "start".to_owned();
        events::append(
            store,
            name,
            seq,
            &[
                Event {
                    at: rfc3339(started),
                    what: What::Started {
                        step: step(),
                        job: None,
                    },
                },
                Event {
                    at: rfc3339(ended),
                    what: What::Ended {
                        step: step(),
                        job: None,
                        duration_ms: millis(
                            ended
                                .checked_sub(started)
                                .expect("overflow when subtracting durations"),
                        ),
                        links: Vec::new(),
                    },
                },
            ],
        )?;
        let failed = Err(StagingError {
            step: "start".into(),
            message: format!("{e:#}"),
            excerpt: String::new(),
            links: Vec::new(),
        });
        let at = rfc3339(ended);
        loop {
            let Some((generation, mut journal)) = read(store, name)? else {
                return Ok(failed_launch);
            };
            if !mine(&journal) {
                return Ok(failed_launch);
            }
            journal.lease = None;
            let newest = journal.result.seq;
            if newest == seq {
                end(&mut journal, &failed);
            }
            if !put(store, name, &journal, generation)? {
                continue;
            }
            let events = closing(&failed, &at);
            if newest == seq {
                events::append(store, name, seq, &events)?;
                return Ok(failed_launch);
            }
            events::append(store, name, seq, &events[..1])?;
            supersede(store, &*self.clock, name, seq, newest)?;
            return Ok(None);
        }
    }
}

/// The failure of `seq`, whose last start died too, on `fault` of the Store
/// if it said so.
fn starts_used_up(seq: u64, fault: Option<&str>) -> StagingError {
    let fault = fault.map_or_else(String::new, |fault| {
        format!(", the last on a fault of the Store ({fault})")
    });
    StagingError {
        step: "start".into(),
        message: format!(
            "the execution of seq {seq} crashed again and again: starts 1 to {MAX_STARTS} all died before it ended{fault}; a new command (an update or a destroy) runs it again"
        ),
        excerpt: String::new(),
        links: Vec::new(),
    }
}
