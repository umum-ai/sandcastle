//! Recovery (PRD §7.3–7.5, §10): lease liveness, starting an execution
//! (reserved in the journal by a conditional write, then spawned), three
//! starts per seq, and the reconciler pass.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use sandcastle_github::GitHub;

use crate::config::Config;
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

/// One reconciler pass (PRD §7.5, this milestone's part): resumes the
/// receipts stuck in `received`, oldest first, then starts an execution for
/// every journal that needs work and has no live lease holder (or ends it
/// `failed` after [`MAX_STARTS`] starts). Safe to run concurrently with
/// commands and with other passes.
pub fn pass(
    store: &dyn Store,
    executor: &dyn Executor,
    github: &GitHub,
    config: &Config,
) -> Result<Report> {
    let mut report = Report::default();
    // shortcut: reads every receipt each pass; index the open ones when receipts are bounded (milestone 10).
    let mut open = Vec::new();
    for key in store.list("receipts")? {
        let id = key.trim_start_matches("receipts/").to_string();
        match ops::receipt(store, &id) {
            Ok(Some(receipt)) if receipt.state == ReceiptState::Received => {
                open.push((receipt.issued_at, id))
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
    use crate::model::{Op, ReceiptState};
    use crate::ops::tests::{
        command, config, finish, github, handle, hold, pinned, receipt_of, state,
    };
    use crate::ops::{enter, load, resume, update};
    use crate::provider::Store;
    use crate::provider::mem::{MemStore, Starts};

    fn run_pass(store: &MemStore, starts: &Starts) -> Vec<String> {
        let report = pass(store, starts, &github(), &config()).unwrap();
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
        enter(&store, "c", "ghost", Op::Up, &pinned("c")).unwrap();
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
        assert_eq!(enter(&store, "x", "demo", Op::Up, &pinned("x")).unwrap(), 1);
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
        assert_eq!(enter(&store, "x", "demo", Op::Up, &pinned("x")).unwrap(), 2);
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
            enter(&store, "m2", "demo", Op::Up, &pinned("m2")).unwrap(),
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
}
