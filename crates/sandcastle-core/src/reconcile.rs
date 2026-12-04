//! Recovery (PRD §7.3–7.5, §10): lease liveness, starting an execution
//! (reserved in the journal by a conditional write, then spawned), three
//! starts per seq, and the reconciler pass.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use sandcastle_github::GitHub;

use crate::config::Config;
use crate::events;
use crate::fault;
use crate::model::{Failure, Handle, Journal, Lease, ReceiptState, Status};
use crate::ops::{self, Refusal};
use crate::provider::{Executor, Store};

/// Starts of one seq; when the last of them died the staging is `failed`.
pub const MAX_STARTS: u64 = 3;
/// How long a reserved start may take to be spawned: a reservation whose
/// process is not running after it (its launcher died) is free again.
pub const START_WINDOW: Duration = Duration::from_secs(15);

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Whether the holder of `lease` on staging `name` lives: a process of its
/// execution runs, or it was reserved within [`START_WINDOW`] and has not
/// taken the lease yet. A lease of milestone 2 names no process: it is held
/// while a converge process of this instance for `name` runs.
pub fn holder_alive(executor: &dyn Executor, name: &str, lease: &Lease) -> Result<bool> {
    let Some(reserved) = lease.reserved_ms else {
        return executor.converging(name);
    };
    if executor.alive(&lease.execution)? {
        return Ok(true);
    }
    let window = START_WINDOW.as_millis() as u64;
    Ok(lease.counted.is_none() && now_ms() < reserved.saturating_add(window))
}

/// What a start did for a staging.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// An execution was spawned; it counts as start `start` of `seq` once it
    /// takes the lease.
    Started { seq: u64, start: u64 },
    /// The last of [`MAX_STARTS`] starts of `seq` died: it ended `failed`.
    Failed { seq: u64 },
}

/// Starts an execution for `name` if its journal needs work and no live
/// execution holds the lease: reserves it by a conditional write (the lease
/// names it), then spawns it. When [`MAX_STARTS`] starts of the seq died, ends
/// the staging `failed` instead. Concurrent callers start at most one.
pub fn start(store: &dyn Store, executor: &dyn Executor, name: &str) -> Result<Option<Action>> {
    let me = uuid::Uuid::new_v4().simple().to_string();
    let mut action = None;
    let written = ops::update(store, name, |current| {
        action = None;
        let Some(mut journal) = current.filter(Journal::needs_work) else {
            return Ok(None);
        };
        if let Some(lease) = &journal.lease
            && holder_alive(executor, name, lease)?
        {
            return Ok(None);
        }
        let seq = journal.desired.seq;
        let observed = &mut journal.observed;
        if observed.starts >= MAX_STARTS {
            let step = observed.step.take().unwrap_or_else(|| "converge".into());
            observed.result.seq = seq;
            observed.result.status = Status::Failed;
            observed.result.error = Some(Failure {
                step,
                message: format!(
                    "the execution crashed repeatedly: {} starts of seq {seq} died before it finished",
                    observed.starts
                ),
                excerpt: None,
                links: None,
            });
            journal.lease = None;
            journal.settles = Some(seq);
            action = Some(Action::Failed { seq });
        } else {
            journal.lease = Some(Lease::reserved(&me, now_ms()));
            action = Some(Action::Started {
                seq,
                start: observed.starts + 1,
            });
        }
        Ok(Some(journal))
    })?;
    let Some(journal) = written else {
        return Ok(None);
    };
    let seq = journal.desired.seq;
    match action {
        Some(Action::Failed { .. }) => {
            let handle = Handle {
                name: name.into(),
                seq,
            };
            let receipt = journal.desired.receipt.as_deref().unwrap_or_default();
            ops::mark_done(store, receipt, &handle)?;
            // The seq's log keeps the failure recorded here, like a run's own
            // (a pass cut short before it is finished by the next reader).
            fault::point("crashed", None);
            events::settle(store, &journal)?;
        }
        _ => {
            fault::point("reserve-spawn", None);
            // A launcher delayed past its window may have lost the reservation:
            // spawn only while it is still ours, renewing the window for the spawn.
            if !renew(store, name, &me)? {
                return Ok(None);
            }
            executor.start(
                &me,
                &[
                    "--name".into(),
                    name.into(),
                    "--seq".into(),
                    seq.to_string(),
                    "--execution".into(),
                    me.clone(),
                ],
            )?;
            // Counted once spawned, also when it dies before taking the lease.
            if let Some(counted) = ops::update(store, name, |current| {
                Ok(current
                    .filter(|j| j.lease.as_ref().is_some_and(|l| l.execution == me))
                    .and_then(|mut j| count(&mut j).then_some(j)))
            })? && let Some(Action::Started { seq, start }) = &mut action
            {
                (*seq, *start) = (counted.desired.seq, counted.observed.starts);
            }
        }
    }
    Ok(action)
}

/// Counts the holder of `journal`'s lease as a start of the desired seq,
/// once per seq; false if it was counted already or nothing is left to do.
pub(crate) fn count(journal: &mut Journal) -> bool {
    let seq = journal.desired.seq;
    let needs_work = journal.needs_work();
    match journal.lease.as_mut() {
        Some(lease) if needs_work && lease.counted != Some(seq) => {
            lease.counted = Some(seq);
            journal.observed.starts += 1;
            true
        }
        _ => false,
    }
}

/// Renews `me`'s reservation of `name` right before its spawn; false if it
/// is no longer `me`'s or its window ran out.
fn renew(store: &dyn Store, name: &str, me: &str) -> Result<bool> {
    let window = START_WINDOW.as_millis() as u64;
    let written = ops::update(store, name, |current| {
        Ok(current.and_then(|mut journal| {
            let lease = journal.lease.as_mut()?;
            let reserved = lease.reserved_ms?;
            let mine = lease.execution == me && lease.counted.is_none();
            if !mine || now_ms() >= reserved.saturating_add(window) {
                return None;
            }
            lease.reserved_ms = Some(now_ms());
            Some(journal)
        }))
    })?;
    Ok(written.is_some())
}

/// What one pass did, one line per action.
#[derive(Debug, Default)]
pub struct Report {
    pub lines: Vec<String>,
    /// Executions started.
    pub started: usize,
    pub errors: Vec<String>,
}

impl Report {
    fn action(&mut self, name: &str, action: Action) {
        let line = match action {
            Action::Started { seq, start } => {
                self.started += 1;
                format!("started {name} seq {seq} start {start}")
            }
            Action::Failed { seq } => format!(
                "failed {name} seq {seq}: the execution crashed repeatedly ({MAX_STARTS} starts)"
            ),
        };
        self.lines.push(line);
    }
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for line in &self.lines {
            writeln!(f, "{line}")?;
        }
        for error in &self.errors {
            writeln!(f, "error: {error}")?;
        }
        if self.started == 0 {
            writeln!(f, "started nothing")?;
        }
        Ok(())
    }
}

/// The longest interval before a failed expiry destroy is queued again.
pub const RETRY_CAP: Duration = Duration::from_secs(6 * 3600);

/// How long after failed attempt `attempt` (0: the first) of an expiry
/// destroy its retry is due: `base`·2^attempt, at most [`RETRY_CAP`].
pub fn retry_interval(base: Duration, attempt: u32) -> Duration {
    2u32.checked_pow(attempt)
        .and_then(|factor| base.checked_mul(factor))
        .map_or(RETRY_CAP, |interval| interval.min(RETRY_CAP))
}

/// The attempt of the expiry destroy `journal` desires, when that is the
/// reconciler's own for `at`, its expiry still the journal's, and ended
/// `failed` (never `needs_attention`): what a retry queues again.
fn failed_attempt(journal: &Journal, at: chrono::DateTime<chrono::Utc>) -> Option<u32> {
    let (name, ms, attempt) = ops::parse_attempt(journal.desired.receipt.as_deref()?)?;
    let block = &journal.observed.result;
    let failed = block.seq == journal.desired.seq && block.status == Status::Failed;
    (failed && name == block.name && ms == at.timestamp_millis()).then_some(attempt)
}

/// When the failed run of `journal`'s desired seq ended: its last
/// `finished` event (settled first, when its writer died before it), else
/// (a result written before milestone 9 kept events) the `issued_at` of
/// its receipt.
fn ended(store: &dyn Store, journal: &Journal) -> Result<chrono::DateTime<chrono::Utc>> {
    events::settle(store, journal)?;
    let log = events::read(store, &journal.observed.result.name, journal.desired.seq)?;
    if let Some(at) = log
        .events
        .iter()
        .rev()
        .find(|e| e["event"] == "finished")
        .and_then(|e| e["at"].as_str())
    {
        return ops::parse_time(at);
    }
    let id = journal.desired.receipt.as_deref().unwrap_or_default();
    let receipt = ops::receipt(store, id)?.context("the failed attempt has no receipt")?;
    ops::parse_time(&receipt.issued_at)
}

/// Queues the destroy of `name` if its expiry passed and none was queued
/// for that expiry yet: a receipt of sandcastle's own, written once per
/// expiry attempt (its request id names the expiry and the attempt),
/// resumed like any stuck receipt. When the attempt the journal desires
/// failed, the next one is queued once [`retry_interval`] passed since it
/// ended. Nothing for a staging that needs attention. The line to report
/// when this call queued it. A journal written before milestone 6 gets its
/// expiry here first.
pub fn expire(
    store: &dyn Store,
    config: &Config,
    name: &str,
    retry: Duration,
) -> Result<Option<String>> {
    let Some(journal) = ops::load_stamped(store, config, name)? else {
        return Ok(None);
    };
    let Some(expiry) = journal.expires_at.clone() else {
        return Ok(None);
    };
    let at = ops::parse_time(&expiry)?;
    let status = journal.observed.result.status;
    if matches!(status, Status::Destroyed | Status::NeedsAttention) || at > chrono::Utc::now() {
        return Ok(None);
    }
    let id = match failed_attempt(&journal, at) {
        Some(attempt) => {
            let due = ended(store, &journal)? + retry_interval(retry, attempt);
            if chrono::Utc::now() < due {
                return Ok(None);
            }
            ops::attempt_id(name, at, attempt + 1)
        }
        None => ops::expiry_id(name, at),
    };
    Ok(ops::queue_expiry(store, &id, name, &expiry)?
        .then(|| format!("expired {name} at {expiry}: queued destroy, receipt {id}")))
}

/// One reconciler pass (PRD §7.5, this milestone's part): queues a destroy
/// for every staging whose expiry passed (once per expiry), resumes the
/// receipts stuck in `received`, oldest first, then starts an execution for
/// every journal that needs work and has no live lease holder (or ends it
/// `failed` after [`MAX_STARTS`] starts). Safe to run concurrently with
/// commands and with other passes. `expiry_retry` is the base of a failed
/// expiry destroy's retry interval (`SANDCASTLE_EXPIRY_RETRY`).
pub fn pass(
    store: &dyn Store,
    executor: &dyn Executor,
    github: &GitHub,
    config: &Config,
    expiry_retry: Duration,
) -> Result<Report> {
    let mut report = Report::default();
    for key in store.list("journal")? {
        let name = key.trim_start_matches("journal/");
        match expire(store, config, name, expiry_retry) {
            Ok(Some(line)) => report.lines.push(line),
            Ok(None) => {}
            Err(e) => report.errors.push(format!("{name}: expiry: {e:#}")),
        }
    }
    // shortcut: reads every receipt each pass; index the open ones when receipts are bounded (milestone 10).
    let mut open = Vec::new();
    for key in store.list("receipts")? {
        let id = key.trim_start_matches("receipts/").to_string();
        match ops::receipt(store, &id) {
            Ok(Some(receipt)) if receipt.state == ReceiptState::Received => {
                open.push((receipt.issued_at, id))
            }
            Ok(Some(receipt)) if receipt.expiry.is_none() => {
                if let Err(e) = ops::restore_expiry(store, &id) {
                    report.errors.push(format!("receipt {id}: {e:#}"));
                }
            }
            Ok(_) => {}
            Err(e) => report.errors.push(format!("receipt {id}: {e:#}")),
        }
    }
    open.sort();
    for (_, id) in open {
        match ops::resume(store, executor, github, config, &id) {
            Ok(resumed) => {
                let handle = resumed.accepted.handle;
                report.lines.push(format!(
                    "resumed receipt {id}: {} seq {}",
                    handle.name, handle.seq
                ));
                if let Some(action) = resumed.started {
                    report.action(&handle.name, action);
                }
            }
            Err(e) if e.is::<Refusal>() => report
                .lines
                .push(format!("resumed receipt {id}: refused: {e}")),
            Err(e) => report.errors.push(format!("receipt {id}: {e:#}")),
        }
    }
    for key in store.list("journal")? {
        let name = key.trim_start_matches("journal/");
        // Finishes the removal of the logs of an ended life cut short, and
        // the terminal events of a result whose writer died before them.
        let purged = ops::load(store, name).and_then(|j| {
            j.map_or(Ok(()), |j| {
                events::purge(store, name, j.life_ended())?;
                events::settle(store, &j)
            })
        });
        if let Err(e) = purged {
            report.errors.push(format!("{name}: logs: {e:#}"));
        }
        match start(store, executor, name) {
            Ok(Some(action)) => report.action(name, action),
            Ok(None) => {}
            Err(e) => report.errors.push(format!("{name}: {e:#}")),
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::converge::take;
    use crate::model::{Op, Pinned, ReceiptState};
    use crate::ops::tests::{
        command, config, finish, github, handle, hold, pinned, receipt_of, state,
    };
    use crate::ops::{enter, load, resume, update};
    use crate::provider::Store;
    use crate::provider::mem::{MemStore, Starts};

    fn run_pass(store: &MemStore, starts: &Starts) -> Vec<String> {
        let report = pass(
            store,
            starts,
            &github(),
            &config(),
            Duration::from_secs(300),
        )
        .unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        report.lines
    }

    fn starts_of(store: &MemStore) -> u64 {
        load(store, "demo").unwrap().unwrap().observed.starts
    }

    #[test]
    fn a_dead_holder_is_free_for_a_pass_and_for_admission() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        let first = hold(&store, &starts);
        assert_eq!(starts_of(&store), 1);
        // A live holder is never doubled.
        assert!(run_pass(&store, &starts).is_empty());
        assert_eq!(starts.count(), 1);

        starts.set_alive(&first, false);
        assert_eq!(run_pass(&store, &starts), ["started demo seq 1 start 2"]);
        // Concurrent passes: the fresh reservation holds the staging.
        assert!(run_pass(&store, &starts).is_empty());
        assert_eq!(starts.count(), 2);
        // The replaced holder can neither take nor record any more.
        assert!(take(&store, "demo", &first).unwrap().is_none());
        assert!(!finish(&store, &first, Status::Ready));
        let second = hold(&store, &starts);
        assert_eq!(starts_of(&store), 2);

        // Admission: a new command on a dead holder starts at once.
        starts.set_alive(&second, false);
        assert_eq!(
            command(&store, &starts, "b", Op::Up, Some(&pinned("b"))).unwrap(),
            handle(2)
        );
        assert_eq!(starts.count(), 3);
        hold(&store, &starts);
        assert_eq!(starts_of(&store), 1);
    }

    #[test]
    fn three_dead_starts_fail_the_seq_and_a_new_command_counts_again() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        for n in 1..=3 {
            let execution = hold(&store, &starts);
            assert_eq!(starts_of(&store), n);
            starts.set_alive(&execution, false);
            if n < 3 {
                assert_eq!(
                    run_pass(&store, &starts),
                    [format!("started demo seq 1 start {}", n + 1)]
                );
            }
        }
        assert_eq!(
            run_pass(&store, &starts),
            ["failed demo seq 1: the execution crashed repeatedly (3 starts)"]
        );
        let journal = load(&store, "demo").unwrap().unwrap();
        let block = &journal.observed.result;
        assert_eq!((block.seq, block.status), (1, Status::Failed));
        let error = block.error.as_ref().unwrap();
        assert!(error.message.contains("crashed repeatedly"), "{error:?}");
        assert_eq!((journal.lease, journal.observed.starts), (None, 3));
        assert_eq!(state(&store, "a").state, ReceiptState::Done);
        assert!(run_pass(&store, &starts).is_empty());
        assert_eq!(starts.count(), 3);

        command(&store, &starts, "b", Op::Up, Some(&pinned("b"))).unwrap();
        hold(&store, &starts);
        assert_eq!(starts_of(&store), 1);
    }

    #[test]
    fn a_reservation_never_spawned_is_free_after_the_window_and_counts_nothing() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        starts.set_alive(&starts.last(), false);
        // A launcher reserved `never` and died before spawning it.
        let reserve = |at: u64| {
            update(&store, "demo", |journal| {
                Ok(journal.map(|mut j| {
                    j.lease = Some(Lease::reserved("never", at));
                    j
                }))
            })
            .unwrap()
        };
        reserve(now_ms());
        assert!(run_pass(&store, &starts).is_empty());
        let window = START_WINDOW.as_millis() as u64;
        reserve(now_ms() - window - 1);
        assert_eq!(run_pass(&store, &starts), ["started demo seq 1 start 2"]);
        // Its launcher, late after all, spawns nothing; spawned anyway, it does nothing.
        assert!(!renew(&store, "demo", "never").unwrap());
        assert!(take(&store, "demo", "never").unwrap().is_none());
        hold(&store, &starts);
        assert_eq!((starts.count(), starts_of(&store)), (2, 2));
    }

    #[test]
    fn a_launcher_past_its_window_spawns_nothing() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        starts.set_alive(&starts.last(), false);
        let window = START_WINDOW.as_millis() as u64;
        update(&store, "demo", |journal| {
            Ok(journal.map(|mut j| {
                j.lease = Some(Lease::reserved("late", now_ms() - window - 1));
                j
            }))
        })
        .unwrap();
        // Expired but not replaced yet: it does not spawn.
        assert!(!renew(&store, "demo", "late").unwrap());
        // Replaced: the replacing reservation renews, the late one never does.
        assert_eq!(run_pass(&store, &starts), ["started demo seq 1 start 2"]);
        assert!(!renew(&store, "demo", "late").unwrap());
        assert_eq!(starts.count(), 2);
    }

    #[test]
    fn a_spawned_execution_that_dies_before_taking_the_lease_counts() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        for n in 1..=3 {
            // Spawned and counted; it dies before it takes the lease.
            assert_eq!(starts_of(&store), n);
            starts.set_alive(&starts.last(), false);
            let lines = run_pass(&store, &starts);
            if n < 3 {
                assert_eq!(lines, [format!("started demo seq 1 start {}", n + 1)]);
            } else {
                assert_eq!(
                    lines,
                    ["failed demo seq 1: the execution crashed repeatedly (3 starts)"]
                );
            }
        }
        assert_eq!(starts.count(), 3);
    }

    #[test]
    fn the_execution_carrying_on_counts_once_as_the_new_seq_first_start() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        let holder = hold(&store, &starts);
        command(&store, &starts, "b", Op::Up, Some(&pinned("b"))).unwrap();
        assert_eq!((starts.count(), starts_of(&store)), (1, 0));
        for _ in 0..2 {
            let journal = take(&store, "demo", &holder).unwrap().unwrap();
            assert_eq!((journal.desired.seq, journal.observed.starts), (2, 1));
        }
    }

    #[test]
    fn a_milestone_2_lease_is_held_while_a_converge_of_the_staging_runs() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        // The lease as milestone 2 wrote it: no link to its process.
        let (bytes, generation) = store.get("journal/demo").unwrap().unwrap();
        let mut journal: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        journal["lease"] = serde_json::json!({ "execution": "m2" });
        journal["observed"]["starts"] = serde_json::Value::Null;
        store
            .put(
                "journal/demo",
                &serde_json::to_vec(&journal).unwrap(),
                generation,
            )
            .unwrap();
        *starts.converging.lock().unwrap() = true;
        assert!(run_pass(&store, &starts).is_empty());
        *starts.converging.lock().unwrap() = false;
        assert_eq!(run_pass(&store, &starts), ["started demo seq 1 start 1"]);
    }

    #[test]
    fn a_resumed_receipt_follows_the_decision_recorded_first() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Ready));

        // The original destroy call stops after its receipt; a pass decides it.
        let receipt = receipt_of("d", "demo", Op::Down);
        store
            .put("receipts/d", &serde_json::to_vec(&receipt).unwrap(), 0)
            .unwrap();
        assert_eq!(
            run_pass(&store, &starts),
            [
                "resumed receipt d: demo seq 2",
                "started demo seq 2 start 1"
            ]
        );
        // The original call goes on: the same handle, the seq does not rise again.
        let resumed = resume(&store, &starts, &github(), &config(), "d").unwrap();
        assert_eq!(resumed.accepted.handle, handle(2));
        assert_eq!(load(&store, "demo").unwrap().unwrap().desired.seq, 2);

        // A pass refuses a destroy of a staging that does not exist yet; once
        // it exists, the original call still gets that refusal.
        let ghost = receipt_of("g", "ghost", Op::Down);
        store
            .put("receipts/g", &serde_json::to_vec(&ghost).unwrap(), 0)
            .unwrap();
        assert_eq!(
            run_pass(&store, &starts),
            ["resumed receipt g: refused: no staging named ghost"]
        );
        enter(&store, &config(), "c", "ghost", Op::Up, &pinned("c"), None).unwrap();
        let refused = resume(&store, &starts, &github(), &config(), "g").unwrap_err();
        assert_eq!(refused.to_string(), "no staging named ghost");
        assert_eq!(load(&store, "ghost").unwrap().unwrap().desired.seq, 1);
    }

    #[test]
    fn a_milestone_2_desired_receipt_keeps_its_seq_when_replaced() {
        let (store, starts) = (MemStore::default(), Starts::default());
        // Milestone 2: `x` entered at seq 1, its converge ran to the end, the
        // admission died before settling it; the journal names only `x`.
        let mut x = receipt_of("x", "demo", Op::Up);
        x.pinned = Some(pinned("x"));
        store
            .put("receipts/x", &serde_json::to_vec(&x).unwrap(), 0)
            .unwrap();
        assert_eq!(
            enter(&store, &config(), "x", "demo", Op::Up, &pinned("x"), None).unwrap(),
            1
        );
        start(&store, &starts, "demo").unwrap();
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Ready));
        let (bytes, generation) = store.get("journal/demo").unwrap().unwrap();
        let mut journal: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        journal.as_object_mut().unwrap().remove("receipts");
        store
            .put(
                "journal/demo",
                &serde_json::to_vec(&journal).unwrap(),
                generation,
            )
            .unwrap();

        command(&store, &starts, "y", Op::Up, Some(&pinned("y"))).unwrap();
        assert_eq!(
            resume(&store, &starts, &github(), &config(), "x")
                .unwrap()
                .accepted
                .handle,
            handle(1)
        );
        let journal = load(&store, "demo").unwrap().unwrap();
        assert_eq!(journal.desired.seq, 2);
        assert_eq!(
            journal.desired.composition["hello"].sha.as_deref(),
            Some("y")
        );
    }

    #[test]
    fn a_receipt_replaced_before_it_was_settled_keeps_its_handle() {
        let (store, starts) = (MemStore::default(), Starts::default());
        let resume = |id: &str| resume(&store, &starts, &github(), &config(), id);
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Ready));

        // X entered the journal at seq 2 and was never settled (serve died
        // after the journal write); its seq ran to its end anyway.
        let mut x = receipt_of("x", "demo", Op::Up);
        x.pinned = Some(pinned("x"));
        store
            .put("receipts/x", &serde_json::to_vec(&x).unwrap(), 0)
            .unwrap();
        assert_eq!(
            enter(&store, &config(), "x", "demo", Op::Up, &pinned("x"), None).unwrap(),
            2
        );
        start(&store, &starts, "demo").unwrap();
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Ready));
        // Y wins later.
        command(&store, &starts, "y", Op::Up, Some(&pinned("y"))).unwrap();
        assert_eq!(state(&store, "x").state, ReceiptState::Received);

        assert_eq!(resume("x").unwrap().accepted.handle, handle(2));
        let settled = state(&store, "x");
        assert_eq!(
            (settled.state, settled.handle),
            (ReceiptState::Done, Some(handle(2)))
        );
        let journal = load(&store, "demo").unwrap().unwrap();
        assert_eq!(journal.desired.seq, 3);
        assert_eq!(
            journal.desired.composition["hello"].sha.as_deref(),
            Some("y")
        );

        // A receipt of milestone 2 that entered the journal is settled by it,
        // never decided again (deciding would reach GitHub and refuse).
        let mut old = serde_json::to_value(receipt_of("m2", "demo", Op::Up)).unwrap();
        old.as_object_mut().unwrap().remove("overrides");
        old.as_object_mut().unwrap().remove("pinned");
        store
            .put("receipts/m2", &serde_json::to_vec(&old).unwrap(), 0)
            .unwrap();
        assert_eq!(
            enter(&store, &config(), "m2", "demo", Op::Up, &pinned("m2"), None).unwrap(),
            4
        );
        assert_eq!(resume("m2").unwrap().accepted.handle, handle(4));
        assert_eq!(state(&store, "m2").state, ReceiptState::Admitted);
        // An undecided one that never entered is replayed from what it stored.
        let mut stuck = serde_json::to_value(receipt_of("m2-bad", "demo", Op::Up)).unwrap();
        stuck["requested"] = serde_json::json!({ "web": "main" });
        stuck.as_object_mut().unwrap().remove("overrides");
        store
            .put("receipts/m2-bad", &serde_json::to_vec(&stuck).unwrap(), 0)
            .unwrap();
        let refused = resume("m2-bad").unwrap_err();
        assert!(refused.to_string().contains("unknown service"), "{refused}");
        assert_eq!(load(&store, "demo").unwrap().unwrap().desired.seq, 4);
    }

    /// Moves the journal's expiry to `ago` before now; the expiry.
    fn expire_now(store: &MemStore, ago: i64) -> String {
        let at = ops::timestamp(chrono::Utc::now() - chrono::TimeDelta::seconds(ago));
        update(store, "demo", |journal| {
            Ok(journal.map(|mut j| {
                j.expires_at = Some(at.clone());
                j
            }))
        })
        .unwrap();
        at
    }

    fn expires_at(store: &MemStore) -> Option<String> {
        ops::get(store, &config(), "demo")
            .unwrap()
            .result
            .expires_at
    }

    #[test]
    fn an_expired_staging_is_destroyed_once_per_expiry() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        let first = expires_at(&store).unwrap();
        let ttl = ops::parse_time(&first).unwrap() - chrono::Utc::now();
        assert!(ttl > chrono::TimeDelta::hours(71), "{first}");
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Ready));
        assert_eq!(expires_at(&store).as_ref(), Some(&first));
        assert!(run_pass(&store, &starts).is_empty());

        let expiry = expire_now(&store, 1);
        let id = ops::expiry_id("demo", ops::parse_time(&expiry).unwrap());
        assert_eq!(
            run_pass(&store, &starts),
            [
                format!("expired demo at {expiry}: queued destroy, receipt {id}"),
                format!("resumed receipt {id}: demo seq 2"),
                "started demo seq 2 start 1".into(),
            ]
        );
        let receipt = state(&store, &id);
        assert_eq!(
            (receipt.actor.as_str(), receipt.surface.as_str(), receipt.op),
            ("sandcastle", "reconciler", Op::Down)
        );
        assert_eq!(receipt.expiry.as_deref(), Some(expiry.as_str()));
        // Another pass (or serve) queues nothing more for that expiry.
        assert!(run_pass(&store, &starts).is_empty());
        assert!(ops::check_request_id(&id).is_err(), "no caller's id: {id}");
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Failed));
        // A milestone-5 execution settling it drops the field; a pass restores it.
        let key = format!("receipts/{id}");
        let (bytes, generation) = store.get(&key).unwrap().unwrap();
        let mut raw: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        raw.as_object_mut().unwrap().remove("expiry");
        store
            .put(&key, &serde_json::to_vec(&raw).unwrap(), generation)
            .unwrap();
        assert_eq!(state(&store, &id).expiry, None);
        assert!(run_pass(&store, &starts).is_empty());
        assert_eq!(state(&store, &id).expiry.as_deref(), Some(expiry.as_str()));
        for _ in 0..3 {
            assert!(run_pass(&store, &starts).is_empty());
        }
        let journal = load(&store, "demo").unwrap().unwrap();
        assert_eq!(
            (journal.desired.seq, store.list("receipts").unwrap().len()),
            (2, 2)
        );
        assert_eq!(expires_at(&store), Some(expiry.clone()));

        // A new create gives a new expiry; destroyed, the staging has none.
        command(&store, &starts, "b", Op::Up, Some(&pinned("b"))).unwrap();
        assert!(expires_at(&store).unwrap() > expiry);
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Ready));
        command(&store, &starts, "d", Op::Down, None).unwrap();
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Destroyed));
        assert_eq!(expires_at(&store), None);
        assert_eq!(load(&store, "demo").unwrap().unwrap().expires_at, None);
        assert!(run_pass(&store, &starts).is_empty());
    }

    #[test]
    fn a_converging_create_is_superseded_by_its_expiry_destroy() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        let holder = hold(&store, &starts);
        let expiry = expire_now(&store, 1);
        let lines = run_pass(&store, &starts);
        assert!(lines[0].starts_with("expired demo"), "{lines:?}");
        let journal = load(&store, "demo").unwrap().unwrap();
        assert_eq!((journal.desired.seq, journal.desired.op), (2, Op::Down));
        assert_eq!(journal.superseded.get(&1), Some(&2));
        assert_eq!(journal.expires_at, Some(expiry));
        assert_eq!(state(&store, "a").state, ReceiptState::Superseded);
        // The holder carries on to the destroy.
        assert!(take(&store, "demo", &holder).unwrap().is_some());
        assert!(finish(&store, &holder, Status::Destroyed));
    }

    #[test]
    fn a_stale_expiry_receipt_is_rejected_and_one_that_entered_keeps_its_seq() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Ready));

        // A pass wrote the receipt and stopped; a create came first.
        let expiry = expire_now(&store, 1);
        let id = ops::expiry_id("demo", ops::parse_time(&expiry).unwrap());
        assert!(ops::queue_expiry(&store, &id, "demo", &expiry).unwrap());
        assert!(!ops::queue_expiry(&store, &id, "demo", &expiry).unwrap());
        command(&store, &starts, "b", Op::Up, Some(&pinned("b"))).unwrap();
        let now = expires_at(&store).unwrap();
        let refusal = format!("the expiry {expiry} of demo changed: expires_at is now {now}");
        assert_eq!(
            run_pass(&store, &starts),
            [format!("resumed receipt {id}: refused: {refusal}")]
        );
        let receipt = state(&store, &id);
        assert_eq!(
            (receipt.state, receipt.refusal),
            (ReceiptState::Rejected, Some(refusal.clone()))
        );
        let refused = resume(&store, &starts, &github(), &config(), &id).unwrap_err();
        assert_eq!(refused.to_string(), refusal);
        assert_eq!(load(&store, "demo").unwrap().unwrap().desired.seq, 2);

        // One that entered the journal before the create is settled on its seq.
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Ready));
        let expiry = expire_now(&store, 1);
        let id = ops::expiry_id("demo", ops::parse_time(&expiry).unwrap());
        assert!(ops::queue_expiry(&store, &id, "demo", &expiry).unwrap());
        let down = Pinned::default();
        assert_eq!(
            enter(
                &store,
                &config(),
                &id,
                "demo",
                Op::Down,
                &down,
                Some(&expiry)
            )
            .unwrap(),
            3
        );
        command(&store, &starts, "c", Op::Up, Some(&pinned("c"))).unwrap();
        assert_eq!(
            resume(&store, &starts, &github(), &config(), &id)
                .unwrap()
                .accepted
                .handle,
            handle(3)
        );
        let receipt = state(&store, &id);
        assert_eq!(
            (receipt.state, receipt.superseded_by),
            (ReceiptState::Superseded, Some(4))
        );
        let journal = load(&store, "demo").unwrap().unwrap();
        assert_eq!((journal.desired.seq, journal.desired.op), (4, Op::Up));
        assert!(journal.expires_at.unwrap() > expiry);
    }

    #[test]
    fn a_journal_before_milestone_6_expires_from_its_last_admitted_create() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        command(&store, &starts, "b", Op::Up, Some(&pinned("b"))).unwrap();
        command(&store, &starts, "d", Op::Down, None).unwrap();
        // As milestone 5 wrote it: no expiry anywhere.
        update(&store, "demo", |journal| {
            Ok(journal.map(|mut j| {
                j.expires_at = None;
                j.observed.result.expires_at = None;
                j
            }))
        })
        .unwrap();
        let issued = ops::parse_time(&state(&store, "b").issued_at).unwrap();
        let expected = ops::timestamp(issued + chrono::TimeDelta::hours(72));
        assert_eq!(expires_at(&store), Some(expected.clone()));
        let journal = load(&store, "demo").unwrap().unwrap();
        assert_eq!(journal.expires_at.as_ref(), Some(&expected));
        assert_eq!(journal.observed.result.expires_at, Some(expected.clone()));
        assert_eq!(expires_at(&store), Some(expected));
    }

    fn pass_with(store: &MemStore, starts: &Starts, base: u64) -> Vec<String> {
        let report = pass(
            store,
            starts,
            &github(),
            &config(),
            Duration::from_secs(base),
        )
        .unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        report.lines
    }

    /// Sets the time of the `finished` event of `seq` (settled first) to
    /// `ago` seconds before now.
    fn finished_ago(store: &MemStore, seq: u64, ago: i64) {
        let journal = load(store, "demo").unwrap().unwrap();
        events::settle(store, &journal).unwrap();
        let key = format!("events/demo/{seq}");
        let (bytes, generation) = store.get(&key).unwrap().unwrap();
        let mut log: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let at = ops::timestamp(chrono::Utc::now() - chrono::TimeDelta::seconds(ago));
        let finished = log["events"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .rfind(|e| e["event"] == "finished")
            .unwrap();
        finished["at"] = at.into();
        store
            .put(&key, &serde_json::to_vec(&log).unwrap(), generation)
            .unwrap();
    }

    /// A ready staging whose expiry passed, its first expiry destroy queued
    /// and ended `failed`; the expiry.
    fn failed_expiry_destroy(store: &MemStore, starts: &Starts) -> String {
        command(store, starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        let holder = hold(store, starts);
        assert!(finish(store, &holder, Status::Ready));
        let expiry = expire_now(store, 1);
        let lines = run_pass(store, starts);
        assert!(lines[0].starts_with("expired demo"), "{lines:?}");
        let holder = hold(store, starts);
        assert!(finish(store, &holder, Status::Failed));
        expiry
    }

    #[test]
    fn the_retry_interval_doubles_up_to_six_hours() {
        let base = Duration::from_secs(300);
        let secs = |attempt| retry_interval(base, attempt).as_secs();
        assert_eq!(
            [secs(0), secs(1), secs(2), secs(6)],
            [300, 600, 1200, 19200]
        );
        for attempt in [7, 31, 32, 64, u32::MAX] {
            assert_eq!(secs(attempt), 6 * 3600, "{attempt}");
        }
        assert_eq!(retry_interval(Duration::from_secs(u64::MAX), 1), RETRY_CAP);
        assert_eq!(retry_interval(Duration::from_secs(5), 2).as_secs(), 20);
    }

    #[test]
    fn a_failed_expiry_destroy_is_queued_again_at_a_growing_interval() {
        let (store, starts) = (MemStore::default(), Starts::default());
        let expiry = failed_expiry_destroy(&store, &starts);
        let at = ops::parse_time(&expiry).unwrap();
        // Not before base·2^0 after the failed attempt's `finished` event.
        assert!(pass_with(&store, &starts, 100).is_empty());
        finished_ago(&store, 2, 95);
        assert!(pass_with(&store, &starts, 100).is_empty());
        finished_ago(&store, 2, 101);
        let first = ops::attempt_id("demo", at, 1);
        assert_eq!(first, format!("{}+1", ops::expiry_id("demo", at)));
        assert!(
            ops::check_request_id(&first).is_err(),
            "no caller's id: {first}"
        );
        assert_eq!(
            pass_with(&store, &starts, 100),
            [
                format!("expired demo at {expiry}: queued destroy, receipt {first}"),
                format!("resumed receipt {first}: demo seq 3"),
                "started demo seq 3 start 1".into(),
            ]
        );
        let receipt = state(&store, &first);
        assert_eq!(
            (receipt.actor.as_str(), receipt.surface.as_str(), receipt.op),
            ("sandcastle", "reconciler", Op::Down)
        );
        assert_eq!(receipt.expiry.as_deref(), Some(expiry.as_str()));
        assert_eq!(receipt.handle, Some(handle(3)));

        // The second failure waits base·2^1.
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Failed));
        finished_ago(&store, 3, 150);
        assert!(pass_with(&store, &starts, 100).is_empty());
        finished_ago(&store, 3, 201);
        let second = ops::attempt_id("demo", at, 2);
        let lines = pass_with(&store, &starts, 100);
        assert_eq!(
            lines[0],
            format!("expired demo at {expiry}: queued destroy, receipt {second}")
        );
        assert!(pass_with(&store, &starts, 100).is_empty());
        // Destroyed: nothing more, ever.
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Destroyed));
        assert!(pass_with(&store, &starts, 1).is_empty());
        assert_eq!(store.list("receipts").unwrap().len(), 4);
        assert_eq!(load(&store, "demo").unwrap().unwrap().desired.seq, 4);
    }

    #[test]
    fn a_long_series_of_retries_waits_six_hours_at_most() {
        let (store, starts) = (MemStore::default(), Starts::default());
        let expiry = failed_expiry_destroy(&store, &starts);
        let at = ops::parse_time(&expiry).unwrap();
        // As attempt 9 of the series left it (base·2^9 is far past the cap).
        let ninth = ops::attempt_id("demo", at, 9);
        update(&store, "demo", |journal| {
            Ok(journal.map(|mut j| {
                j.desired.receipt = Some(ninth.clone());
                j.receipts.insert(2, ninth.clone());
                j
            }))
        })
        .unwrap();
        finished_ago(&store, 2, 6 * 3600 - 60);
        assert!(pass_with(&store, &starts, 300).is_empty());
        finished_ago(&store, 2, 6 * 3600 + 1);
        let lines = pass_with(&store, &starts, 300);
        let tenth = ops::attempt_id("demo", at, 10);
        assert_eq!(
            lines[..2],
            [
                format!("expired demo at {expiry}: queued destroy, receipt {tenth}"),
                format!("resumed receipt {tenth}: demo seq 3"),
            ]
        );
    }

    #[test]
    fn a_failed_expiry_destroy_without_events_is_retried_from_its_receipt() {
        let (store, starts) = (MemStore::default(), Starts::default());
        let expiry = failed_expiry_destroy(&store, &starts);
        let at = ops::parse_time(&expiry).unwrap();
        // As written before milestone 9: no events, nothing owed.
        update(&store, "demo", |journal| {
            Ok(journal.map(|mut j| {
                j.settles = None;
                j
            }))
        })
        .unwrap();
        let id = ops::expiry_id("demo", at);
        let issued = |ago: i64| {
            let key = format!("receipts/{id}");
            let (bytes, generation) = store.get(&key).unwrap().unwrap();
            let mut receipt: crate::model::Receipt = serde_json::from_slice(&bytes).unwrap();
            receipt.issued_at =
                ops::timestamp(chrono::Utc::now() - chrono::TimeDelta::seconds(ago));
            store
                .put(&key, &serde_json::to_vec(&receipt).unwrap(), generation)
                .unwrap();
        };
        issued(250);
        assert!(pass_with(&store, &starts, 300).is_empty());
        assert!(events::read(&store, "demo", 2).unwrap().events.is_empty());
        issued(301);
        let retry = ops::attempt_id("demo", at, 1);
        let lines = pass_with(&store, &starts, 300);
        assert_eq!(
            lines[0],
            format!("expired demo at {expiry}: queued destroy, receipt {retry}")
        );
        assert_eq!(load(&store, "demo").unwrap().unwrap().desired.seq, 3);
    }

    #[test]
    fn a_retry_enters_only_while_its_failed_attempt_is_desired() {
        let (store, starts) = (MemStore::default(), Starts::default());
        let expiry = failed_expiry_destroy(&store, &starts);
        let at = ops::parse_time(&expiry).unwrap();
        // A pass wrote the retry's receipt and stopped; a user's destroy came
        // first (it keeps the expiry).
        let retry = ops::attempt_id("demo", at, 1);
        assert!(ops::queue_expiry(&store, &retry, "demo", &expiry).unwrap());
        assert!(!ops::queue_expiry(&store, &retry, "demo", &expiry).unwrap());
        command(&store, &starts, "d", Op::Down, None).unwrap();
        assert_eq!(
            load(&store, "demo").unwrap().unwrap().expires_at,
            Some(expiry.clone())
        );
        let refusal = format!(
            "the failed expiry destroy {} of demo is no longer its desired command: seq 3 is d",
            ops::expiry_id("demo", at)
        );
        assert_eq!(
            run_pass(&store, &starts),
            [format!("resumed receipt {retry}: refused: {refusal}")]
        );
        assert_eq!(state(&store, &retry).state, ReceiptState::Rejected);
        // The user's destroy fails: it is no expiry destroy, never retried.
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Failed));
        finished_ago(&store, 3, 3600);
        assert!(pass_with(&store, &starts, 1).is_empty());
        assert_eq!(load(&store, "demo").unwrap().unwrap().desired.seq, 3);
    }

    #[test]
    fn an_expiry_receipt_refused_for_needing_attention_stays_refused() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Ready));
        command(&store, &starts, "d", Op::Down, None).unwrap();
        let holder = hold(&store, &starts);
        let expiry = expire_now(&store, 1);
        let id = ops::expiry_id("demo", ops::parse_time(&expiry).unwrap());
        assert!(ops::queue_expiry(&store, &id, "demo", &expiry).unwrap());
        assert!(finish(&store, &holder, Status::NeedsAttention));
        // Pass A's journal write refuses it; A stops before its receipt write.
        let refused = enter(
            &store,
            &config(),
            &id,
            "demo",
            Op::Down,
            &Pinned::default(),
            Some(&expiry),
        );
        let refusal = format!("{:#}", refused.unwrap_err());
        assert!(
            refusal.contains("demo needs attention (seq 2)"),
            "{refusal}"
        );
        // A person's destroy leaves needs_attention and keeps the expiry.
        command(&store, &starts, "d2", Op::Down, None).unwrap();
        assert_eq!(
            load(&store, "demo").unwrap().unwrap().expires_at,
            Some(expiry)
        );
        // Pass B resumes the receipt: the same decision, not an admission.
        assert_eq!(
            run_pass(&store, &starts),
            [format!("resumed receipt {id}: refused: {refusal}")]
        );
        assert_eq!(state(&store, &id).state, ReceiptState::Rejected);
        let journal = load(&store, "demo").unwrap().unwrap();
        assert_eq!(
            (journal.desired.seq, journal.desired.receipt.as_deref()),
            (3, Some("d2"))
        );
        assert_eq!(journal.seq_of(&id), None);
    }

    #[test]
    fn a_staging_that_needs_attention_gets_no_expiry_destroy() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Ready));
        command(&store, &starts, "d", Op::Down, None).unwrap();
        let holder = hold(&store, &starts);
        // An expiry receipt written before the destroy ended.
        let expiry = expire_now(&store, 1);
        let id = ops::expiry_id("demo", ops::parse_time(&expiry).unwrap());
        assert!(ops::queue_expiry(&store, &id, "demo", &expiry).unwrap());
        assert!(finish(&store, &holder, Status::NeedsAttention));
        let refusal = "demo needs attention (seq 2): no expiry destroy is queued for it, the \
                       next command of a person decides";
        assert_eq!(
            run_pass(&store, &starts),
            [format!("resumed receipt {id}: refused: {refusal}")]
        );
        // Its expiry passed: passes queue nothing, retry nothing.
        expire_now(&store, 7200);
        for _ in 0..3 {
            assert!(pass_with(&store, &starts, 1).is_empty());
        }
        let journal = load(&store, "demo").unwrap().unwrap();
        assert_eq!(
            (journal.desired.seq, journal.observed.result.status),
            (2, Status::NeedsAttention)
        );
        assert_eq!(store.list("receipts").unwrap().len(), 3);
        // The next command leaves it, and counts like any.
        command(&store, &starts, "b", Op::Up, Some(&pinned("b"))).unwrap();
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Ready));
    }
}
