//! The run and its hold: one run at a time, taken over through its end when
//! its holder is killed at any step, resumed by a later pass when it fails.

use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_passes_racing_for_the_hold_never_hold_together() {
    let h = harness(NAMED);
    h.ready("aa", json!({})).await;
    h.ready("bb", json!({})).await;
    h.destroyed("aa").await;
    let first = Arc::new(h.new_ops());
    let me = first.me.clone();
    // A's write of its hold waits; B runs a whole reclamation meanwhile
    let write = h
        .store
        .hold(move |k, v| k == reclaim::KEY && String::from_utf8_lossy(v).contains(&me));
    let a_pass = {
        let ops = first.clone();
        tokio::spawn(async move { sandcastle_server::reconcile(&ops).await })
    };
    h.store.entered.notified().await;
    sandcastle_server::reconcile(&h.new_ops()).await;
    assert_eq!(h.said().len(), 3, "{:?}", h.said());
    write.send(()).unwrap();
    a_pass.await.unwrap();
    // A's write lost: it found the batch retired, and ran nothing
    assert_eq!(h.said().len(), 3, "{:?}", h.said());
    let stops = h.registry.docker().iter().filter(|l| *l == "stop").count();
    assert_eq!(stops, 1);
    assert!(owed(&h).is_empty());
}

/// The holder of a run killed at `point` (`collector`: while its collector
/// runs, paused): the start line is written and no end line; the first pass
/// after the death takes the run over, lets the collector end, starts the
/// registry and reports what was eligible at the start, bytes exact.
async fn killed_holder(point: &str) {
    let h = harness(NAMED);
    let aa = h.ready("aa", json!({})).await;
    let bb = h.ready("bb", json!({})).await;
    let (a, b) = (Own::of(&h, "aa-1", &aa), Own::of(&h, "bb-1", &bb));
    let own = a.own(&h);
    h.destroyed("aa").await;
    let holder = h.new_ops();
    let paused = (point == "collector").then(|| h.registry.pause_collector());
    let reached = h.faults.arm(point);
    tokio::select! {
        biased;
        _ = reached => {}
        () = h.registry.collector_paused.notified(), if paused.is_some() => {}
        _ = sandcastle_server::reconcile(&holder) => panic!("the run ended before {point}"),
    }
    h.executor.kill(&holder.me);
    assert_eq!(h.said(), [started(&own)], "{point}");
    assert!(*h.registry.stopped.lock().unwrap(), "{point}");

    let taker = h.new_ops();
    let resumed = tokio::spawn(async move { sandcastle_server::reconcile(&taker).await });
    if let Some(go) = paused {
        // the taker waits for the collector before going on
        h.clock.until_sleeping(1).await;
        assert!(!h.registry.docker().contains(&"start".to_owned()));
        go.send(()).unwrap();
    }
    h.driven(resumed).await.unwrap();
    assert!(!*h.registry.stopped.lock().unwrap(), "{point}");
    assert!(h.registry.gate.lock().unwrap().is_none(), "{point}");
    let resumed = format!(
        "reclamation of the registry's stored bytes resumed, left by {}: 2 digests, {} bytes",
        holder.me,
        own.values().sum::<u64>()
    );
    assert_eq!(
        h.said(),
        [started(&own), resumed, freed(&own), END.into()],
        "{point}"
    );
    let docker = h.registry.docker();
    assert_eq!(docker.last().unwrap(), "released", "{point}");
    assert_eq!(docker.iter().filter(|l| *l == "gate kept").count(), 1);
    for d in [&a.layer, &a.manifest] {
        assert!(!h.registry.stores(d), "{point}: {d}");
    }
    assert!(h.registry.stores(&b.config));
    assert!(h.registry.files("bb-1", &b.manifest).is_some());
    assert!(owed(&h).is_empty());
}

#[tokio::test]
async fn a_holder_killed_after_the_stop_is_taken_over() {
    killed_holder("reclaim-after-stop").await;
}

#[tokio::test]
async fn a_holder_killed_while_its_collector_runs_is_taken_over_once_it_ended() {
    killed_holder("collector").await;
}

#[tokio::test]
async fn a_holder_killed_after_the_last_deletion_is_taken_over_reporting_what_it_freed() {
    killed_holder("reclaim-after-collect").await;
}

#[tokio::test]
async fn a_holder_killed_before_the_start_is_taken_over() {
    killed_holder("reclaim-before-start").await;
}

/// Holders killed one after another at `points`, the last once the registry
/// accepts pushes again, before it reported: a push by hand links a digest
/// they deleted anew in another repository; the last taker keeps that data
/// and still reports what was freed, from the records written before each
/// start (a taker records what an earlier collection deleted too).
async fn killed_then_pushed_again(points: &[&str]) {
    let h = harness(NAMED);
    let aa = h.ready("aa", json!({})).await;
    let bb = h.ready("bb", json!({})).await;
    let (a, b) = (Own::of(&h, "aa-1", &aa), Own::of(&h, "bb-1", &bb));
    let own = a.own(&h);
    h.destroyed("aa").await;
    let mut said = vec![started(&own)];
    for point in points {
        let holder = h.new_ops();
        let reached = h.faults.arm(point);
        tokio::select! {
            _ = reached => {}
            _ = sandcastle_server::reconcile(&holder) => panic!("the run ended before {point}"),
        }
        h.executor.kill(&holder.me);
        said.push(format!(
            "reclamation of the registry's stored bytes resumed, left by {}: 2 digests, {} bytes",
            holder.me,
            own.values().sum::<u64>()
        ));
    }
    assert!(!h.registry.stores(&a.layer));
    h.registry.link("qa/again", std::slice::from_ref(&a.layer));

    let taker = h.new_ops();
    let resumed = tokio::spawn(async move { sandcastle_server::reconcile(&taker).await });
    h.driven(resumed).await.unwrap();
    said.extend([freed(&own), END.into()]);
    assert_eq!(h.said(), said);
    assert!(h.registry.stores(&a.layer));
    assert!(!h.registry.stores(&a.manifest));
    assert!(h.registry.stores(&b.config));
    assert!(!*h.registry.stopped.lock().unwrap());
    assert!(h.registry.gate.lock().unwrap().is_none());
    assert!(owed(&h).is_empty());
}

#[tokio::test]
async fn a_holder_killed_after_the_start_is_taken_over_reporting_what_it_freed_though_pushed_again()
{
    killed_then_pushed_again(&["reclaim-after-start"]).await;
}

/// The first holder dies after its collection deleted the data, before its
/// record; its taker finds the digests absent and dies after the start.
#[tokio::test]
async fn a_second_taker_still_reports_what_the_first_holder_freed_before_its_record() {
    killed_then_pushed_again(&["reclaim-after-collect", "reclaim-after-start"]).await;
}

#[tokio::test]
async fn a_failed_run_is_named_kept_owed_and_resumed_by_a_later_pass() {
    let h = harness(NAMED);
    let aa = h.ready("aa", json!({})).await;
    let a = Own::of(&h, "aa-1", &aa);
    let mut all = a.own(&h);
    all.insert(a.config.clone(), h.registry.size(&a.config));
    h.destroyed("aa").await;
    *h.registry.fail_free.lock().unwrap() = true;

    pass(&h).await;
    let said = h.said();
    assert_eq!(said[0], started(&all));
    assert!(
        said[1].starts_with("reclamation of the registry's stored bytes failed: docker stop"),
        "{said:?}"
    );
    assert_eq!(said.len(), 2);
    assert_eq!(owed(&h).len(), 3);
    assert!(h.registry.stores(&a.layer));

    pass(&h).await;
    let said = h.said();
    assert!(said[2].contains("resumed, failed (docker stop"), "{said:?}");
    assert_eq!(said[3..], [freed(&all), END.into()]);
    assert!(!h.registry.stores(&a.layer));
    assert!(owed(&h).is_empty());
}
