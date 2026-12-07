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
