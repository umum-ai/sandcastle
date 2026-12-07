//! A start lost with its launcher: a claim launched as the same start, an
//! unrecorded launch found by its key, each lost start counted and logged once.

use super::*;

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
