//! Execution recovery (PRD §7.2 `lease`, §7.3 steps 1 and 8, §7.4, §7.5, §10,
//! §13 "Fault injection"): an execution stopped at a fault-injection point is
//! found dead by the next reconciler pass (or admission) and started again,
//! three starts per seq; a dead execution's state lock is released; stuck
//! leases and lost slots are cleared.

use crate::common;

use common::{HELLO_PROBE, Harness, block, call, sha};
use sandcastle_core::staging::Status;
use serde_json::{Value, json};

mod launches;
mod reconcile_command;
mod slots;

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
    let other = h.executor.start("demo", 1, "other", &[]).await.unwrap();
    let e = h.converge_as(&other).run("demo", 1).await.unwrap_err();
    assert!(e.to_string().contains("this start was replaced"), "{e}");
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
