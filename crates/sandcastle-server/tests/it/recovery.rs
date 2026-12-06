//! Execution recovery (PRD §7.2 `lease`, §7.3 steps 1 and 8, §7.4, §7.5, §10,
//! §13 "Fault injection"): an execution stopped at a fault-injection point is
//! found dead by the next reconciler pass (or admission) and started again,
//! three starts per seq; a dead execution's state lock is released; stuck
//! leases and lost slots are cleared.

use crate::common;

use common::{HELLO_PROBE, Harness, block, call, sha};
use sandcastle_core::staging::Status;
use serde_json::{Value, json};

const POINTS: [&str; 7] = [
    "after-lease",
    "after-build-claim",
    "mid-build",
    "mid-apply",
    "mid-migration",
    "mid-probe",
    "before-terminal-write",
];

/// A reconciler pass through the entry `sandcastle reconcile` calls, on the
/// harness's Ops.
async fn pass(h: &Harness) {
    sandcastle_server::reconcile(&h.ops).await;
}

/// The recovery's events of a seq's log, over MCP: `start <n>`, `dead <n>
/// <holder>`, `lost <n>`, `released <lock> <generation> <holder>`.
async fn recovery(h: &Harness, name: &str, seq: u64) -> Vec<String> {
    let logs = h.logs(name, seq).await.unwrap();
    logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| match e["event"].as_str().unwrap() {
            "execution_started" => Some(format!("start {}", e["start"])),
            "dead_holder" => Some(format!("dead {} {}", e["start"], e["holder"])),
            "lost_start" => Some(format!("lost {}", e["start"])),
            "lock_released" => Some(format!(
                "released {} {} {}",
                e["lock"], e["generation"], e["holder"]
            )),
            _ => None,
        })
        .collect()
}

fn starts(h: &Harness) -> usize {
    h.executor.starts().len()
}

/// The staging's journal record.
fn journal(h: &Harness, name: &str) -> Value {
    let record = &h.store.dump()[&format!("journal/{name}")];
    serde_json::from_slice(&record.value).unwrap()
}

/// The slots of `limits.stagings`: the names that hold one.
fn slots(h: &Harness) -> Vec<String> {
    let live: Value = serde_json::from_slice(&h.store.dump()["live"].value).unwrap();
    live.as_object().unwrap().keys().cloned().collect()
}

#[tokio::test]
async fn an_execution_stopped_at_any_point_is_started_again_by_the_next_pass_and_ends_ready() {
    for point in POINTS {
        let h = Harness::new();
        h.create("demo", json!({})).await.unwrap();
        if point == "mid-probe" {
            // the service is not ready yet: the probe waits to try again
            h.targets.answer(HELLO_PROBE, 503, "starting");
        }
        let dead = h.crash_at(point, "demo", 1).await;
        h.targets.answers.lock().unwrap().clear();
        assert_eq!(
            block(h.get("demo").await.unwrap()).status,
            Status::Converging
        );
        pass(&h).await;
        assert_eq!(starts(&h), 2, "{point}");
        let result = h.run("demo", 1).await;
        assert_eq!(result.status, Status::Ready, "{point}: {:?}", result.error);
        let mut log = recovery(&h, "demo", 1).await;
        log.retain(|e| !e.starts_with("released"));
        assert_eq!(
            log,
            ["start 1", &format!("dead 1 \"{dead}\""), "start 2"],
            "{point}"
        );
        if point == "mid-migration" {
            // the migration jobs ran again, from the start
            assert_eq!(h.jobs.jobs().len(), 2);
        }
        // the terminal write released the lease
        assert_eq!(journal(&h, "demo")["lease"], Value::Null);
    }
}

#[tokio::test]
async fn a_dead_execution_s_lock_is_released_at_its_generation_and_the_same_bundle_applied_again() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let dead = h.crash_at("mid-apply", "demo", 1).await;
    let lock = h.iac.locks.lock().unwrap()["demo"].clone();
    assert_eq!(lock.holder, dead);
    let pending = h.iac.applies.lock().unwrap()[0].request.clone();
    assert_eq!(journal(&h, "demo")["pending"]["execution"], json!(dead));
    pass(&h).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    {
        let applies = h.iac.applies.lock().unwrap();
        assert_eq!(applies.len(), 2);
        // the same inputs, from a stack fetched into the new run's own directory
        assert_eq!(applies[1].request.inputs, pending.inputs);
        assert_eq!(applies[1].request.env, pending.env);
        assert_eq!(applies[1].module, applies[0].module);
    }
    assert!(h.iac.locks.lock().unwrap().is_empty());
    assert_eq!(
        recovery(&h, "demo", 1).await,
        [
            "start 1".into(),
            format!("dead 1 \"{dead}\""),
            "start 2".into(),
            format!("released \"{}\" {} \"{dead}\"", lock.id, lock.generation),
        ]
    );
}

#[tokio::test]
async fn a_lock_whose_generation_changed_after_the_read_survives_and_the_seq_needs_attention() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.crash_at("mid-apply", "demo", 1).await;
    *h.iac.relock.lock().unwrap() = true;
    pass(&h).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::NeedsAttention, "{:?}", result.error);
    // the record written again survives, and the block names it
    let lock = h.iac.locks.lock().unwrap()["demo"].clone();
    assert_eq!((lock.holder.as_str(), lock.generation), ("exec-1", 2));
    let attention = result.attention.unwrap();
    let named = attention.lock.unwrap();
    assert_eq!((named.id, named.holder), (lock.id, lock.holder));
    // the log claims no release
    assert!(
        !recovery(&h, "demo", 1)
            .await
            .iter()
            .any(|e| e.starts_with("released"))
    );
    assert_eq!(h.iac.applies.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_lock_another_holder_took_is_never_released_and_the_seq_needs_attention_naming_it() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.crash_at("mid-apply", "demo", 1).await;
    // someone took the state's lock by hand meanwhile
    h.iac.locks.lock().unwrap().clear();
    let other = h.iac.take("demo", "operator@laptop");
    pass(&h).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::NeedsAttention, "{:?}", result.error);
    assert_eq!(result.error, None);
    let named = result.attention.unwrap().lock.unwrap();
    assert_eq!(
        (named.id.as_str(), named.holder.as_str()),
        (other.id.as_str(), "operator@laptop")
    );
    assert_eq!(h.iac.locks.lock().unwrap()["demo"], other);
    assert_eq!(
        block(h.wait("demo", 1, 0).await.unwrap()).status,
        Status::NeedsAttention
    );
    // nothing more was applied
    assert_eq!(h.iac.applies.lock().unwrap().len(), 1);
}

/// A dead apply that had created hello's container, not yet in the state:
/// the replay of its pending bundle checks the labelled containers first,
/// ends in `needs_attention` naming that container, applies nothing and
/// frees the staging.
#[tokio::test]
async fn a_replay_meeting_a_container_its_dead_apply_left_outside_the_state_needs_attention() {
    let mut h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    *h.iac.unrecorded.lock().unwrap() = true;
    h.crash_at("mid-apply", "demo", 1).await;
    let left = "sandcastle_test_demo_hello";
    assert!(h.docker.has(left, "demo", "test"));
    assert_eq!(h.iac.addresses("demo").unwrap(), [] as [String; 0]);
    h.restart();
    pass(&h).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::NeedsAttention, "{:?}", result.error);
    let attention = result.attention.unwrap();
    let names: Vec<_> = attention
        .resources
        .iter()
        .map(|r| (&*r.name, &*r.id))
        .collect();
    assert_eq!(names, [(left, h.docker.id_of(left).as_str())]);
    assert_eq!(h.iac.applies.lock().unwrap().len(), 1);
    assert_eq!(
        block(h.wait("demo", 1, 0).await.unwrap()).status,
        Status::NeedsAttention
    );
    assert_eq!(journal(&h, "demo")["lease"], Value::Null);
    assert_eq!(starts(&h), 2);
}

#[tokio::test]
async fn the_third_dead_start_fails_the_seq_naming_its_starts_and_an_update_converges_again() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    for _ in 0..3 {
        h.crash_at("after-lease", "demo", 1).await;
        pass(&h).await;
    }
    assert_eq!(starts(&h), 3);
    let result = block(h.wait("demo", 1, 0).await.unwrap());
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "start");
    assert!(
        error.message.contains("crashed") && error.message.contains("starts 1 to 3"),
        "{}",
        error.message
    );
    let log = recovery(&h, "demo", 1).await;
    assert_eq!(log.len(), 6, "{log:?}");
    assert_eq!(log[4..], ["start 3".to_owned(), "dead 3 \"exec-3\"".into()]);
    // no fourth start, also on later passes
    pass(&h).await;
    assert_eq!(starts(&h), 3);

    let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
    assert_eq!(handle["seq"], 2);
    assert_eq!(starts(&h), 4);
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(recovery(&h, "demo", 2).await, ["start 1"]);
}

#[tokio::test]
async fn three_executions_dead_before_taking_the_lease_fail_the_seq_too() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    for _ in 0..3 {
        h.executor.kill(&h.executor.last("demo"));
        pass(&h).await;
    }
    assert_eq!(starts(&h), 3);
    let result = block(h.get("demo").await.unwrap());
    assert_eq!(result.status, Status::Failed);
    assert!(result.error.unwrap().message.contains("starts 1 to 3"));
}

#[tokio::test]
async fn a_third_start_that_lives_through_a_pass_is_let_finish() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    for _ in 0..2 {
        h.crash_at("mid-build", "demo", 1).await;
        pass(&h).await;
    }
    pass(&h).await;
    assert_eq!(starts(&h), 3);
    assert_eq!(
        block(h.get("demo").await.unwrap()).status,
        Status::Converging
    );
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
}

#[tokio::test]
async fn re_entry_by_the_holder_costs_no_start_and_a_competing_live_execution_does_no_work() {
    use sandcastle_core::providers::Executor;
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let holder = h.executor.last("demo");
    // the holder took the lease and lives on
    let reached = h.faults.arm("after-lease");
    let converge = h.converge_as(&holder);
    tokio::select! {
        biased;
        _ = reached => {}
        r = converge.run("demo", 1) => panic!("{r:?}"),
    }
    pass(&h).await;
    assert_eq!(starts(&h), 1);
    // another execution, launched anyway, exits without work
    let other = h.executor.start("demo", 1, "other").await.unwrap();
    let e = h.converge_as(&other).run("demo", 1).await.unwrap_err();
    assert!(e.to_string().contains(&holder), "{e}");
    assert!(h.builder.builds.lock().unwrap().is_empty());
    // the holder taking the lease again is no new start
    let result = h.converge_as(&holder).run("demo", 1).await.unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(recovery(&h, "demo", 1).await, ["start 1"]);
}

#[tokio::test]
async fn a_live_holder_moving_to_a_newer_seq_begins_that_seq_s_count() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.crash_at("after-lease", "demo", 1).await;
    pass(&h).await;
    let second = h.executor.last("demo");
    // start 2 of seq 1 builds when an update comes; it moves on to seq 2
    let release = h.gates.hold("build", "demo");
    let reached = h.faults.arm("mid-apply");
    let converge = h.converge_as(&second);
    let drive = async {
        h.gates.entered.notified().await;
        let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
        assert_eq!(handle["seq"], 2);
        release.send(()).unwrap();
        reached.await.unwrap();
    };
    tokio::select! {
        r = converge.run("demo", 1) => panic!("{r:?}"),
        () = drive => {}
    }
    h.executor.kill(&second);
    assert_eq!(starts(&h), 2);
    assert_eq!(recovery(&h, "demo", 2).await, ["start 1"]);
    pass(&h).await;
    assert_eq!(starts(&h), 3);
    assert_eq!(
        recovery(&h, "demo", 2).await,
        [
            "start 1".into(),
            format!("dead 1 \"{second}\""),
            "start 2".into()
        ]
    );
    let result = h.run("demo", 2).await;
    assert_eq!((result.seq, result.status), (2, Status::Ready));
}

#[tokio::test]
async fn two_passes_overlapping_on_one_store_launch_one_replacement() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.crash_at("after-lease", "demo", 1).await;
    // serve's tick is held in the replacement's launch while the command runs
    let release = h.executor.hold("demo", 1);
    let tick = {
        let ops = h.ops.clone();
        tokio::spawn(async move { ops.reconcile("serve").await })
    };
    h.executor.held.notified().await;
    sandcastle_server::reconcile(&h.new_ops()).await;
    release.send(Ok(())).unwrap();
    tick.await.unwrap();
    assert_eq!(starts(&h), 2);
    assert_eq!(
        recovery(&h, "demo", 1).await,
        ["start 1", "dead 1 \"exec-1\"", "start 2"]
    );
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
}

#[tokio::test]
async fn after_a_serve_restart_a_dead_holder_is_restarted_and_a_live_one_is_not_doubled() {
    // dead before the restart
    let mut h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.crash_at("mid-migration", "demo", 1).await;
    h.restart();
    let _serve = h.serve_background();
    h.clock.until_sleeping(1).await;
    assert_eq!(starts(&h), 2);
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);

    // alive across the restart, holding the lease
    let mut h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let holder = h.executor.last("demo");
    let reached = h.faults.arm("mid-build");
    let converge = h.converge_as(&holder);
    tokio::select! {
        biased;
        _ = reached => {}
        r = converge.run("demo", 1) => panic!("{r:?}"),
    }
    h.restart();
    let _serve = h.serve_background();
    h.tick().await;
    assert_eq!(starts(&h), 1);
}

#[tokio::test]
async fn a_launched_execution_not_yet_holding_the_lease_is_not_doubled_and_restarted_once_dead() {
    let mut h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.restart();
    let _serve = h.serve_background();
    h.tick().await;
    h.tick().await;
    assert_eq!(starts(&h), 1);
    h.executor.kill(&h.executor.last("demo"));
    h.tick().await;
    assert_eq!(starts(&h), 2);
    assert_eq!(
        recovery(&h, "demo", 1).await,
        ["start 1", "dead 1 \"exec-1\"", "start 2"]
    );
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
}

#[tokio::test]
async fn a_claim_whose_launcher_died_before_the_launch_is_launched_as_the_same_start() {
    let mut h = Harness::new();
    // serve dies with the lease claimed, nothing launched
    let reached = h.faults.arm("after-claim");
    tokio::select! {
        biased;
        _ = reached => {}
        r = h.create("demo", json!({})) => panic!("{r:?}"),
    }
    assert_eq!(journal(&h, "demo")["lease"]["holder"], Value::Null);
    assert_eq!(starts(&h), 0);
    h.restart();
    pass(&h).await;
    assert_eq!(starts(&h), 1);
    assert_eq!(journal(&h, "demo")["lease"]["start"], 1);
    assert_eq!(recovery(&h, "demo", 1).await, ["start 1"]);
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
}

#[tokio::test]
async fn an_execution_its_dead_launcher_never_recorded_is_found_by_its_key_and_counted() {
    let mut h = Harness::new();
    // serve dies with the execution launched, its id not recorded
    let reached = h.faults.arm("after-launch");
    tokio::select! {
        biased;
        _ = reached => {}
        r = h.create("demo", json!({})) => panic!("{r:?}"),
    }
    let key = journal(&h, "demo")["lease"]["key"].clone();
    assert_eq!(journal(&h, "demo")["lease"]["holder"], Value::Null);
    h.restart();
    // nor did the launch record it: the child is found by its key alone
    h.executor.lose(key.as_str().unwrap());
    pass(&h).await;
    pass(&h).await;
    // alive: recorded, not doubled
    assert_eq!(starts(&h), 1);
    assert_eq!(journal(&h, "demo")["lease"]["holder"], "exec-1");
    h.executor.kill("exec-1");
    pass(&h).await;
    assert_eq!(starts(&h), 2);
    assert_eq!(
        recovery(&h, "demo", 1).await,
        ["start 1", "dead 1 \"exec-1\"", "start 2"]
    );
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
}

#[tokio::test]
async fn a_start_lost_with_its_launcher_is_counted_and_logged_and_the_next_start_launched() {
    let mut h = Harness::new();
    h.stop_after_launch(h.create("demo", json!({}))).await;
    h.lose_launch("demo");
    pass(&h).await;
    assert_eq!(starts(&h), 2);
    assert_eq!(journal(&h, "demo")["lease"]["start"], 2);
    assert_eq!(
        recovery(&h, "demo", 1).await,
        ["start 1", "lost 1", "start 2"]
    );
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
}

/// Asserts that seq `seq` of `name` ended `failed` at `start` as a seq whose
/// starts all died, on `get`, `wait`, `list` and `logs` (`log`, its recovery
/// events).
async fn failed_again_and_again(h: &Harness, name: &str, seq: u64, log: &[&str]) {
    let get = block(h.get(name).await.unwrap());
    let wait = block(h.wait(name, seq, 0).await.unwrap());
    for result in [get, wait] {
        assert_eq!((result.seq, result.status), (seq, Status::Failed));
        let error = result.error.unwrap();
        assert_eq!(error.step, "start");
        assert_eq!(
            error.message,
            format!(
                "the execution of seq {seq} crashed again and again: starts 1 to 3 all died \
                 before it ended; a new command (an update or a destroy) runs it again"
            )
        );
    }
    let list = h.list().await.unwrap();
    let listed = &list["stagings"][0];
    assert_eq!(
        (&listed["name"], &listed["seq"], &listed["status"]),
        (&json!(name), &json!(seq), &json!("failed")),
        "{list}"
    );
    assert_eq!(recovery(h, name, seq).await, log);
    // no fourth start, also on later passes
    let before = starts(h);
    pass(h).await;
    assert_eq!(starts(h), before);
}

#[tokio::test]
async fn three_lost_starts_fail_the_seq_at_start_and_an_update_runs_it_again() {
    let mut h = Harness::new();
    h.stop_after_launch(h.create("demo", json!({}))).await;
    h.lose_launch("demo");
    for _ in 0..2 {
        h.stop_after_launch(pass(&h)).await;
        h.lose_launch("demo");
    }
    pass(&h).await;
    assert_eq!(starts(&h), 3);
    let log = [
        "start 1", "lost 1", "start 2", "lost 2", "start 3", "lost 3",
    ];
    failed_again_and_again(&h, "demo", 1, &log).await;

    let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
    assert_eq!(handle["seq"], 2);
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(recovery(&h, "demo", 2).await, ["start 1"]);
}

#[tokio::test]
async fn lost_starts_and_dead_holders_count_together_and_a_destroy_runs_after_them() {
    let mut h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.crash_at("after-lease", "demo", 1).await;
    h.stop_after_launch(pass(&h)).await;
    h.lose_launch("demo");
    pass(&h).await;
    h.crash_at("after-lease", "demo", 1).await;
    pass(&h).await;
    assert_eq!(starts(&h), 3);
    let log = [
        "start 1",
        "dead 1 \"exec-1\"",
        "start 2",
        "lost 2",
        "start 3",
        "dead 3 \"exec-3\"",
    ];
    failed_again_and_again(&h, "demo", 1, &log).await;

    let handle = h.destroy("demo").await.unwrap();
    assert_eq!(handle["seq"], 2);
    h.run("demo", 2).await;
    let result = block(h.wait("demo", 2, 0).await.unwrap());
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
}

/// Stops `create` of `name` once its execution is launched and before the
/// launch is recorded in the lease, then lets `serve` die.
async fn launched_unrecorded(h: &mut Harness, name: &str) {
    let reached = h.faults.arm("after-launch");
    tokio::select! {
        biased;
        _ = reached => {}
        r = h.create(name, json!({})) => panic!("{r:?}"),
    }
    assert_eq!(journal(h, name)["lease"]["holder"], Value::Null);
    h.restart();
}

#[tokio::test]
async fn an_unrecorded_launch_that_takes_the_lease_and_ends_logs_its_start_once() {
    let mut h = Harness::new();
    launched_unrecorded(&mut h, "demo").await;
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
    pass(&h).await;
    assert_eq!(starts(&h), 1);
    assert_eq!(recovery(&h, "demo", 1).await, ["start 1"]);
    assert_eq!(block(h.get("demo").await.unwrap()).status, Status::Ready);
}

#[tokio::test]
async fn an_unrecorded_launch_dead_before_the_lease_is_counted_and_replaced_by_start_2() {
    let mut h = Harness::new();
    launched_unrecorded(&mut h, "demo").await;
    h.executor.kill("exec-1");
    pass(&h).await;
    assert_eq!(starts(&h), 2);
    assert_eq!(
        recovery(&h, "demo", 1).await,
        ["start 1", "dead 1 \"exec-1\"", "start 2"]
    );
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pass_that_dies_logging_a_dead_start_leaves_its_lease_to_the_next_pass() {
    let mut h = Harness::new();
    // nobody logged start 1: its launcher died before, its execution too
    launched_unrecorded(&mut h, "demo").await;
    h.executor.kill("exec-1");
    assert_eq!(recovery(&h, "demo", 1).await, Vec::<String>::new());
    let discard = h.store.hold(|key, value| {
        key == "events/demo/1" && String::from_utf8_lossy(value).contains("execution_started")
    });
    let first = {
        let ops = h.ops.clone();
        tokio::spawn(async move { sandcastle_server::reconcile(&ops).await })
    };
    h.store.entered.notified().await;
    drop(discard);
    first.await.unwrap();
    // the pass died before replacing the lease: the evidence stays
    assert_eq!(starts(&h), 1);
    assert_eq!(journal(&h, "demo")["lease"]["start"], 1);
    h.restart();
    pass(&h).await;
    assert_eq!(starts(&h), 2);
    assert_eq!(
        recovery(&h, "demo", 1).await,
        ["start 1", "dead 1 \"exec-1\"", "start 2"]
    );
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_start_whose_execution_recorded_itself_and_died_before_logging_it_is_logged_once() {
    let h = Harness::new();
    // the launch is in flight when the execution takes the lease
    let launched = h.executor.hold("demo", 1);
    let create = tokio::spawn(call(
        h.router.clone(),
        "create_staging",
        json!({"name": "demo"}),
    ));
    h.executor.held.notified().await;
    // the execution records itself and dies at the write of its start
    let discard = h.store.hold(|key, value| {
        key == "events/demo/1" && String::from_utf8_lossy(value).contains("execution_started")
    });
    let converge = h.converge_as("exec-1");
    let run = tokio::spawn(async move { converge.run("demo", 1).await });
    h.store.entered.notified().await;
    drop(discard);
    assert!(run.await.unwrap().is_err());
    h.executor.kill("exec-1");
    assert_eq!(journal(&h, "demo")["lease"]["holder"], "exec-1");
    launched.send(Ok(())).unwrap();
    create.await.unwrap().unwrap();
    // its launcher logged it
    assert_eq!(recovery(&h, "demo", 1).await, ["start 1"]);
    pass(&h).await;
    assert_eq!(starts(&h), 2);
    assert_eq!(
        recovery(&h, "demo", 1).await,
        ["start 1", "dead 1 \"exec-1\"", "start 2"]
    );
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
}

#[tokio::test]
async fn a_lease_left_on_a_terminal_staging_is_cleared() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    let mut record: Value = journal(&h, "demo");
    record["lease"] = json!({"holder": "exec-9", "launcher": "serve-9", "by": "serve", "key": "k", "seq": 1, "start": 1});
    let generation = h.store.dump()["journal/demo"].generation;
    let value = serde_json::to_vec(&record).unwrap();
    sandcastle_core::store::Store::put(&*h.store, "journal/demo", &value, generation).unwrap();
    pass(&h).await;
    assert_eq!(journal(&h, "demo")["lease"], Value::Null);
    assert_eq!(starts(&h), 1);
    assert_eq!(block(h.get("demo").await.unwrap()).status, Status::Ready);
}

#[tokio::test]
async fn a_create_stopped_after_its_reservation_is_admitted_once_on_the_slot_it_reserved() {
    let mut h = Harness::new();
    let reached = h.faults.arm("after-reservation");
    tokio::select! {
        biased;
        _ = reached => {}
        r = h.create_with("r-1", "demo", json!({})) => panic!("{r:?}"),
    }
    assert_eq!(slots(&h), ["demo"]);
    assert!(!h.store.dump().contains_key("journal/demo"));
    h.restart();
    pass(&h).await;
    assert_eq!(h.receipt("r-1")["state"], "admitted");
    assert_eq!(slots(&h), ["demo"]);
    assert_eq!(h.executor.starts(), [("demo".into(), 1)]);
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
}

#[tokio::test]
async fn a_reservation_nothing_holds_is_returned_and_one_in_flight_is_not() {
    let mut h = Harness::new();
    h.ready("aa", json!({})).await;
    h.ready("bb", json!({})).await;
    h.github
        .set_branch("demo/hello", "topic", &sha("hello-topic"));
    let reached = h.faults.arm("after-reservation");
    tokio::select! {
        biased;
        _ = reached => {}
        r = h.create_with("r-cc", "cc", json!({"hello": "topic"})) => panic!("{r:?}"),
    }
    // cc's admission is in flight: its slot is not given to dd
    let refused = h.create("dd", json!({})).await.unwrap_err();
    assert!(refused.starts_with("staging_limit: "), "{refused}");
    // cc's ref is gone when it is resumed: refused, its reservation is free
    h.github.remove_branch("demo/hello", "topic");
    h.restart();
    pass(&h).await;
    assert_eq!(h.receipt("r-cc")["state"], "rejected");
    assert_eq!(slots(&h), ["aa", "bb"]);
    assert_eq!(h.create("dd", json!({})).await.unwrap()["seq"], 1);
    assert_eq!(slots(&h), ["aa", "bb", "dd"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_create_and_another_process_s_pass_meeting_on_its_receipt_admit_it_once() {
    let h = Harness::new();
    // serve's create has reserved its slot and is held at its journal's write
    let release = h.store.hold(|key, _| key == "journal/demo");
    let arguments = json!({"name": "demo", "request_id": "r-1"});
    let create = tokio::spawn(call(h.router.clone(), "create_staging", arguments));
    h.store.entered.notified().await;
    // `sandcastle reconcile` resumes the same receipt meanwhile
    sandcastle_server::reconcile(&h.new_ops()).await;
    release.send(()).unwrap();
    let handle = create.await.unwrap().unwrap();
    assert_eq!(
        (handle["seq"].clone(), handle["request_id"].clone()),
        (json!(1), json!("r-1"))
    );
    assert_eq!(block(h.get("demo").await.unwrap()).seq, 1);
    assert_eq!(h.executor.starts(), [("demo".into(), 1)]);
    assert_eq!(slots(&h), ["demo"]);
    assert_eq!(recovery(&h, "demo", 1).await, ["start 1"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_process_s_pass_never_decides_or_frees_an_admission_in_flight() {
    let h = Harness::new();
    h.ready("aa", json!({})).await;
    h.ready("bb", json!({})).await;
    h.github
        .set_branch("demo/hello", "topic", &sha("hello-topic"));
    // serve's create of cc has resolved its ref and reserved the last slot,
    // and is held at its journal's write
    let release = h.store.hold(|key, _| key == "journal/cc");
    let arguments = json!({"name": "cc", "request_id": "r-cc", "overrides": {"hello": "topic"}});
    let create = tokio::spawn(call(h.router.clone(), "create_staging", arguments));
    h.store.entered.notified().await;
    // the ref is gone when `sandcastle reconcile` meets the receipt
    h.github.remove_branch("demo/hello", "topic");
    sandcastle_server::reconcile(&h.new_ops()).await;
    assert_eq!(h.receipt("r-cc")["state"], "received");
    assert_eq!(slots(&h), ["aa", "bb", "cc"]);
    let refused = h.create("dd", json!({})).await.unwrap_err();
    assert!(refused.starts_with("staging_limit: "), "{refused}");
    release.send(()).unwrap();
    let handle = create.await.unwrap().unwrap();
    assert_eq!(
        (handle["seq"].clone(), handle["request_id"].clone()),
        (json!(1), json!("r-cc"))
    );
    assert_eq!(h.receipt("r-cc")["state"], "admitted");
    let cc = h
        .executor
        .starts()
        .iter()
        .filter(|(n, _)| n == "cc")
        .count();
    assert_eq!(cc, 1);
    assert_eq!(slots(&h), ["aa", "bb", "cc"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_request_for_the_same_name_never_frees_the_slot_of_the_first_in_flight() {
    let h = Harness::new();
    h.ready("aa", json!({})).await;
    h.ready("bb", json!({})).await;
    h.github
        .set_branch("demo/hello", "topic", &sha("hello-topic"));
    // request A's create of cc has reserved the last slot and is held at its
    // journal's write
    let release = h.store.hold(|key, _| key == "journal/cc");
    let arguments = json!({"name": "cc", "request_id": "r-a"});
    let create = tokio::spawn(call(h.router.clone(), "create_staging", arguments));
    h.store.entered.notified().await;
    // request B for cc shares the slot; its journal write never lands
    drop(h.store.hold(|key, _| key == "journal/cc"));
    let b = h
        .create_with("r-b", "cc", json!({"hello": "topic"}))
        .await
        .unwrap_err();
    assert!(b.starts_with("internal: "), "{b}");
    assert_eq!(h.receipt("r-b")["state"], "received");
    // B's ref is gone when the pass resumes it: refused, A keeps the slot
    h.github.remove_branch("demo/hello", "topic");
    pass(&h).await;
    assert_eq!(h.receipt("r-b")["state"], "rejected");
    assert_eq!(slots(&h), ["aa", "bb", "cc"]);
    let refused = h.create("dd", json!({})).await.unwrap_err();
    assert!(refused.starts_with("staging_limit: "), "{refused}");
    release.send(()).unwrap();
    let handle = create.await.unwrap().unwrap();
    assert_eq!(
        (handle["seq"].clone(), handle["request_id"].clone()),
        (json!(1), json!("r-a"))
    );
    let cc = h
        .executor
        .starts()
        .iter()
        .filter(|(n, _)| n == "cc")
        .count();
    assert_eq!(cc, 1);
    assert_eq!(slots(&h), ["aa", "bb", "cc"]);
}

#[tokio::test]
async fn a_command_on_a_staging_whose_holder_is_dead_starts_an_execution_at_once() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let dead = h.crash_at("mid-build", "demo", 1).await;
    let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
    assert_eq!(handle["seq"], 2);
    assert_eq!(starts(&h), 2);
    assert_eq!(
        recovery(&h, "demo", 1).await,
        ["start 1".into(), format!("dead 1 \"{dead}\"")]
    );
    assert_eq!(recovery(&h, "demo", 2).await, ["start 1"]);
    assert_eq!(
        block(h.wait("demo", 1, 0).await.unwrap()).status,
        Status::Superseded
    );
    let result = h.run("demo", 2).await;
    assert_eq!((result.seq, result.status), (2, Status::Ready));
}

#[tokio::test]
async fn a_destroy_after_a_dead_execution_ends_destroyed_and_leaves_nothing() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    h.crash_at("mid-apply", "demo", 2).await;
    let result = h.destroyed("demo").await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(h.docker.all(), [] as [common::Container; 0]);
    assert!(h.iac.locks.lock().unwrap().is_empty());
    pass(&h).await;
    assert_eq!(slots(&h), Vec::<String>::new());
}

/// Who launched each start of a seq, by its `execution_started` events.
async fn launchers(h: &Harness, name: &str, seq: u64) -> Vec<String> {
    let logs = h.logs(name, seq).await.unwrap();
    let events = logs["events"].as_array().unwrap().iter();
    events
        .filter(|e| e["event"] == "execution_started")
        .map(|e| e["by"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn the_reconcile_command_prints_and_logs_the_start_it_launched() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let dead = h.crash_at("mid-build", "demo", 1).await;
    // its own Ops on the same Store, as the command loads them
    let printed = sandcastle_server::reconcile(&h.new_ops()).await;
    assert_eq!(
        printed,
        [format!(
            "demo seq 1: holder {dead} of start 1 is dead; launched start 2"
        )]
    );
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
    let by = launchers(&h, "demo", 1).await;
    assert_eq!(by.len(), 2, "{by:?}");
    assert!(by[0].starts_with("mcp request "), "{by:?}");
    assert_eq!(by[1], "sandcastle reconcile");
    // a pass with nothing to do says so
    let printed = sandcastle_server::reconcile(&h.new_ops()).await;
    assert_eq!(printed.len(), 1);
    assert!(printed[0].starts_with("nothing to do"), "{printed:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_reconcile_command_reports_its_launch_when_logging_the_start_fails() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let dead = h.crash_at("mid-build", "demo", 1).await;
    // the command's write of start 2 to the events log fails
    let discard = h.store.hold(|key, value| {
        key == "events/demo/1" && String::from_utf8_lossy(value).contains("\"start\":2")
    });
    let ops = h.new_ops();
    let pass = tokio::spawn(async move { sandcastle_server::reconcile(&ops).await });
    h.store.entered.notified().await;
    drop(discard);
    assert_eq!(
        pass.await.unwrap(),
        [format!(
            "demo seq 1: holder {dead} of start 1 is dead; launched start 2"
        )]
    );
    assert_eq!(starts(&h), 2);
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
    // the execution logged its start itself
    assert_eq!(launchers(&h, "demo", 1).await[1], "sandcastle reconcile");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_reconcile_command_reports_its_launch_when_a_later_part_of_its_pass_fails() {
    let h = Harness::new();
    h.ready("aa", json!({})).await;
    h.create("demo", json!({})).await.unwrap();
    let dead = h.crash_at("after-lease", "demo", 1).await;
    // aa's reservation is left for the pass's sweep to return
    h.destroyed("aa").await;
    assert_eq!(slots(&h), ["aa", "demo"]);
    // the sweep's write, after the launch of demo's start 2, fails
    let discard = h.store.hold(|key, _| key == "live");
    let ops = h.new_ops();
    let pass = tokio::spawn(async move { sandcastle_server::reconcile(&ops).await });
    h.store.entered.notified().await;
    drop(discard);
    let lines = pass.await.unwrap();
    assert_eq!(
        lines[0],
        format!("demo seq 1: holder {dead} of start 1 is dead; launched start 2")
    );
    // then only the removal of what destroyed aa built
    assert!(
        lines[1..].iter().all(|l| l.starts_with("removed ")),
        "{lines:#?}"
    );
    let demo = h.executor.starts().into_iter().filter(|(n, _)| n == "demo");
    assert_eq!(demo.count(), 2);
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
}

#[tokio::test]
async fn a_start_launched_by_serve_s_pass_names_serve() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.crash_at("mid-build", "demo", 1).await;
    let _serve = h.serve_background();
    h.clock.until_sleeping(1).await;
    assert_eq!(starts(&h), 2);
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
    assert_eq!(launchers(&h, "demo", 1).await[1], "serve");
}

#[tokio::test]
async fn the_reconcile_command_runs_one_pass_and_returns() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.crash_at("after-lease", "demo", 1).await;
    let now = h.now();
    // its own Ops on the same Store, as the command loads them; no clock moves
    sandcastle_server::reconcile(&h.new_ops()).await;
    assert_eq!(h.now(), now);
    assert_eq!(starts(&h), 2);
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
}
