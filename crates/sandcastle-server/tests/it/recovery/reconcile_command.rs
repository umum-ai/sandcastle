//! `sandcastle reconcile` and serve's pass: one pass, the start it launched
//! printed and logged, its launch reported when a later part fails.

use super::*;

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

/// A pass the Store fails (unreachable, or on `gcp` Google's credentials
/// refused) could not do its work: the command exits non-zero with what it
/// printed, and the reconcile job's retry does the work once the Store
/// answers again.
#[tokio::test]
async fn a_pass_the_store_fails_exits_non_zero_and_its_retry_does_the_work() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let dead = h.crash_at("mid-build", "demo", 1).await;
    h.store.fail(|_| true);
    let failed = sandcastle_server::pass(&h.new_ops()).await.unwrap_err();
    assert!(failed.error.contains("unreachable"), "{failed:?}");
    assert_eq!(starts(&h), 1);
    h.store.heal();
    let printed = sandcastle_server::pass(&h.new_ops()).await.unwrap();
    assert_eq!(
        printed,
        [format!(
            "demo seq 1: holder {dead} of start 1 is dead; launched start 2"
        )]
    );
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
}

/// The Store failing a later part (the sweep's journals) fails the pass, and
/// the lines of what it did before are printed all the same.
#[tokio::test]
async fn a_pass_the_store_fails_midway_keeps_its_lines() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let dead = h.crash_at("mid-build", "demo", 1).await;
    h.store.fail(|key| key.starts_with("sweep/"));
    let failed = sandcastle_server::pass(&h.new_ops()).await.unwrap_err();
    assert!(failed.error.starts_with("sweep: "), "{failed:?}");
    assert_eq!(
        failed.lines,
        [format!(
            "demo seq 1: holder {dead} of start 1 is dead; launched start 2"
        )]
    );
}

/// An error of one part that is no Store's (the registry refusing its link
/// scan, as `gcp`'s unbuilt `Registry` refuses) is a line: the command
/// exits 0.
#[tokio::test]
async fn a_pass_whose_registry_refuses_exits_zero() {
    let h = Harness::new();
    let owed = json!({"counter": 0, "owed": [["gone-1", format!("sha256:{}", "a".repeat(64))]], "hold": null});
    let record = owed.to_string();
    sandcastle_core::store::Store::put(&*h.store, "reclaim", record.as_bytes(), 0).unwrap();
    *h.registry.fail_scan.lock().unwrap() = true;
    let printed = sandcastle_server::pass(&h.new_ops()).await.unwrap();
    assert_eq!(printed, Vec::<String>::new());
    let said = h.said();
    assert!(
        said.iter().any(|l| l.contains("the link scan failed")),
        "{said:?}"
    );
}

/// The Store failing the list of replies leaves every owed reply unwritten:
/// the pass fails, its lines kept, and its retry writes the reply.
#[tokio::test]
async fn a_pass_the_store_fails_listing_the_replies_exits_non_zero_and_its_retry_writes_them() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let dead = h.crash_at("mid-build", "demo", 1).await;
    *h.comments.refuse.lock().unwrap() = true;
    let event = common::comment_event(601, "demo/hello", 1, "sandcastle list", h.now());
    assert_eq!(common::deliver_to(h.router.clone(), &event).await, 202);
    *h.comments.refuse.lock().unwrap() = false;
    h.store.fail(|key| key == "replies/");
    let failed = sandcastle_server::pass(&h.new_ops()).await.unwrap_err();
    assert!(failed.error.starts_with("replies: "), "{failed:?}");
    assert_eq!(
        failed.lines,
        [format!(
            "demo seq 1: holder {dead} of start 1 is dead; launched start 2"
        )]
    );
    assert_eq!(h.comments.on("demo/hello", 1).len(), 0);
    h.store.heal();
    let printed = sandcastle_server::pass(&h.new_ops()).await.unwrap();
    assert_eq!(printed.len(), 1, "{printed:?}");
    assert!(
        printed[0].starts_with("reply to comment 601: "),
        "{printed:?}"
    );
    assert_eq!(h.comments.on("demo/hello", 1).len(), 1);
}
