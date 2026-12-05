//! Reclaiming the registry's stored bytes (milestone 13;
//! `docs/system/overview.md`, "The registry's stored bytes" and "Reclaiming
//! the stored bytes"): once an incarnation is removed, the data of every
//! blob and manifest it pushed is freed by a reconciler pass, in `serve` and
//! in `sandcastle reconcile`, unless a repository still links it; one run at
//! a time, resumed through its end when its holder dies or fails, its lines
//! written as they happen; executions wait it out and never fail of it.

mod common;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use common::{Call, FakeDocker, Harness, INTERVAL, TTL, Trap, assets_config, sha};
use sandcastle_core::{reclaim, staging::Status};
use serde_json::json;

/// Each staging its own layer and manifest; the empty config shared.
const NAMED: &str = "{STAGING: '{name}'}";
/// The same artifact for every staging.
const FIXED: &str = "{STAGING: everyone}";

const END: &str = "reclamation of the registry's stored bytes ended";

fn harness(args: &str) -> Harness {
    Harness::with_config("test", Arc::<FakeDocker>::default(), &assets_config(args))
}

async fn pass(h: &Harness) -> Vec<String> {
    sandcastle_server::reconcile(&h.ops).await
}

/// The asset artifact of an incarnation: its manifest and blobs.
struct Own {
    manifest: String,
    layer: String,
    config: String,
}

impl Own {
    fn of(h: &Harness, inc: &str, ready: &sandcastle_core::staging::ResultBlock) -> Self {
        let manifest = ready.builds["site"].digest.clone();
        let [layer, config] = h.registry.blobs_of(inc, &manifest);
        Self {
            manifest,
            layer,
            config,
        }
    }

    /// Its layer and manifest, with the bytes of their data.
    fn own(&self, h: &Harness) -> BTreeMap<String, u64> {
        [&self.layer, &self.manifest]
            .into_iter()
            .map(|d| (d.clone(), h.registry.size(d)))
            .collect()
    }
}

fn started(digests: &BTreeMap<String, u64>) -> String {
    format!(
        "reclamation of the registry's stored bytes started: {} unlinked digests, {} bytes",
        digests.len(),
        digests.values().sum::<u64>()
    )
}

fn freed(digests: &BTreeMap<String, u64>) -> String {
    let list: Vec<&str> = digests.keys().map(String::as_str).collect();
    format!(
        "reclamation freed {} blobs and manifests, {} bytes: {}",
        digests.len(),
        digests.values().sum::<u64>(),
        list.join(", ")
    )
}

/// A whole collection of `digests`, as the docker double sees it.
fn collection(digests: &BTreeMap<String, u64>) -> Vec<String> {
    let list: Vec<&str> = digests.keys().map(String::as_str).collect();
    vec![
        "gate".into(),
        "stop".into(),
        format!("collector {}", list.join(" ")),
        "recorded".into(),
        "start".into(),
        "probe".into(),
        "released".into(),
    ]
}

fn owed(h: &Harness) -> BTreeSet<(String, String)> {
    reclaim::read(&*h.store).unwrap().1.owed
}

fn owed_by(inc: &str, digests: &[&String]) -> BTreeSet<(String, String)> {
    let owed = digests.iter().map(|d| (inc.to_owned(), (*d).clone()));
    owed.collect()
}

#[tokio::test]
async fn a_destroy_frees_the_incarnations_own_data_in_a_reconcile_pass_and_keeps_a_live_ones() {
    let h = harness(NAMED);
    let aa = h.ready("aa", json!({})).await;
    let bb = h.ready("bb", json!({})).await;
    let (a, b) = (Own::of(&h, "aa-1", &aa), Own::of(&h, "bb-1", &bb));
    assert_eq!(a.config, b.config);
    assert_ne!(a.layer, b.layer);
    let own = a.own(&h);
    h.destroyed("aa").await;

    pass(&h).await;
    for d in [&a.layer, &a.manifest] {
        assert!(!h.registry.stores(d), "{d}");
    }
    // the config bb links, and all of bb, stay stored and pullable
    for d in [&b.layer, &b.manifest, &b.config] {
        assert!(h.registry.stores(d), "{d}");
    }
    assert!(h.registry.files("bb-1", &b.manifest).is_some());
    assert_eq!(h.said(), [started(&own), freed(&own), END.into()]);
    assert_eq!(h.registry.docker(), collection(&own));
    assert!(owed(&h).is_empty());
    // the next pass has nothing to do
    let again = pass(&h).await;
    assert!(again[0].starts_with("nothing to do"), "{again:?}");
    assert_eq!(h.said().len(), 3);
}

#[tokio::test]
async fn ttl_expiry_frees_all_of_the_incarnation_in_a_serve_pass() {
    let h = harness(NAMED);
    let aa = h.ready("aa", json!({})).await;
    let a = Own::of(&h, "aa-1", &aa);
    let mut all = a.own(&h);
    all.insert(a.config.clone(), h.registry.size(&a.config));
    let serve = h.serve_background();
    h.clock.until_sleeping(1).await;
    h.advance(TTL);
    h.tick().await;
    assert_eq!(h.run("aa", 2).await.status, Status::Destroyed);
    assert!(h.said().is_empty());

    h.tick().await;
    for d in all.keys() {
        assert!(!h.registry.stores(d), "{d}");
    }
    assert_eq!(h.said(), [started(&all), freed(&all), END.into()]);
    serve.abort();
}

#[tokio::test]
async fn a_manifest_swept_while_the_incarnation_lived_is_freed_at_its_removal() {
    let h = harness(NAMED);
    let first = h.ready("aa", json!({})).await;
    let old = Own::of(&h, "aa-1", &first);
    h.github.set_site("feature", &sha("site-feature"));
    let update = json!({"site": "feature"});
    let second = h.ready("aa", update.clone()).await;
    let new = Own::of(&h, "aa-1", &second);
    assert_ne!(new.manifest, old.manifest);
    // kept live by updates until the sweeper deleted the replaced manifest
    let mut updated = h.now().as_secs();
    while h.registry.holds("aa-1", &old.manifest) {
        h.advance(INTERVAL);
        if h.now().as_secs() - updated >= 3 * INTERVAL {
            assert_eq!(h.ready("aa", update.clone()).await.status, Status::Ready);
            updated = h.now().as_secs();
        }
        pass(&h).await;
    }
    // unlinked, but its incarnation lives: nothing is freed yet
    assert!(h.registry.stores(&old.manifest));
    assert!(h.said().is_empty());
    let mut all = old.own(&h);
    all.extend(new.own(&h));
    all.insert(new.config.clone(), h.registry.size(&new.config));

    h.destroyed("aa").await;
    pass(&h).await;
    for d in all.keys() {
        assert!(!h.registry.stores(d), "{d}");
    }
    assert_eq!(h.said(), [started(&all), freed(&all), END.into()]);
}

#[tokio::test]
async fn a_name_created_again_before_the_reclamation_keeps_the_data_it_links() {
    let h = harness(FIXED);
    let first = h.ready("aa", json!({})).await;
    let a = Own::of(&h, "aa-1", &first);
    h.destroyed("aa").await;
    let again = h.ready("aa", json!({})).await;
    assert_eq!(again.builds["site"].digest, a.manifest);

    pass(&h).await;
    for d in [&a.layer, &a.manifest, &a.config] {
        assert!(h.registry.stores(d), "{d}");
    }
    assert!(h.registry.files("aa-3", &a.manifest).is_some());
    // nothing eligible: no line, nothing of the registry touched, the batch
    // retired
    assert!(h.said().is_empty(), "{:?}", h.said());
    assert!(h.registry.docker().is_empty());
    assert!(owed(&h).is_empty());
}

#[tokio::test]
async fn a_pending_artifact_keeps_the_data_it_links() {
    let h = harness(FIXED);
    let first = h.ready("aa", json!({})).await;
    let a = Own::of(&h, "aa-1", &first);
    h.create("bb", json!({})).await.unwrap();
    h.crash_at("after-pending", "bb", 1).await;
    assert!(h.registry.holds("bb-1", &a.manifest));
    h.destroyed("aa").await;

    pass(&h).await;
    for d in [&a.layer, &a.manifest, &a.config] {
        assert!(h.registry.stores(d), "{d}");
    }
    assert!(h.said().is_empty(), "{:?}", h.said());
    assert!(h.registry.docker().is_empty());
}

#[tokio::test]
async fn a_foreign_repository_keeps_what_it_links_an_artifact_or_a_bare_blob() {
    let h = harness(NAMED);
    let aa = h.ready("aa", json!({})).await;
    let cc = h.ready("cc", json!({})).await;
    let (a, c) = (Own::of(&h, "aa-1", &aa), Own::of(&h, "cc-1", &cc));
    // copied by hand: aa's artifact whole, cc's layer alone, no manifest
    h.registry.copy("aa-1", &a.manifest, "qa/copy-of-a");
    h.registry.link("qa/blob", std::slice::from_ref(&c.layer));
    h.destroyed("aa").await;
    h.destroyed("cc").await;

    let only = BTreeMap::from([(c.manifest.clone(), h.registry.size(&c.manifest))]);
    pass(&h).await;
    assert!(!h.registry.stores(&c.manifest));
    for d in [&a.layer, &a.manifest, &a.config, &c.layer] {
        assert!(h.registry.stores(d), "{d}");
    }
    assert!(h.registry.files("qa/copy-of-a", &a.manifest).is_some());
    assert_eq!(h.said(), [started(&only), freed(&only), END.into()]);
}

#[tokio::test]
async fn with_nothing_owed_or_nothing_eligible_no_line_and_no_gate_stop_or_start() {
    let h = harness(FIXED);
    let again = pass(&h).await;
    assert!(again[0].starts_with("nothing to do"), "{again:?}");
    h.ready("aa", json!({})).await;
    h.ready("bb", json!({})).await;
    h.destroyed("aa").await;
    // aa owes its digests; bb links every one of them
    pass(&h).await;
    assert!(h.said().is_empty(), "{:?}", h.said());
    assert!(h.registry.docker().is_empty());
    assert!(owed(&h).is_empty());
}

#[tokio::test]
async fn a_digest_owed_again_while_a_batch_runs_stays_owed_and_a_later_run_frees_it() {
    let h = harness(NAMED);
    let aa = h.ready("aa", json!({})).await;
    let bb = h.ready("bb", json!({})).await;
    let (a, b) = (Own::of(&h, "aa-1", &aa), Own::of(&h, "bb-1", &bb));
    // bb's destroy under way: its assets pulled, its IaC destroy held
    let destroy = h.gates.hold("destroy", "bb");
    h.destroy("bb").await.unwrap();
    let (_, bb_down) = h.spawn_run("bb", 2);
    h.gates.entered.notified().await;
    h.destroyed("aa").await;

    // A removes aa-1 and runs a batch: the config, linked by bb-1, is in it
    // but not eligible
    let go = h.registry.pause_free();
    let first = Arc::new(h.new_ops());
    let a_pass = {
        let ops = first.clone();
        tokio::spawn(async move { sandcastle_server::reconcile(&ops).await })
    };
    h.registry.free_paused.notified().await;
    let own = a.own(&h);
    assert_eq!(h.said(), [started(&own)]);
    // meanwhile bb ends destroyed and B removes bb-1, owing the config again;
    // B holds nothing while A does
    destroy.send(()).unwrap();
    let down = bb_down.await.unwrap().unwrap();
    assert_eq!(down.status, Status::Destroyed);
    let second = h.new_ops();
    sandcastle_server::reconcile(&second).await;
    assert_eq!(h.said().len(), 1, "{:?}", h.said());
    let mut expected = owed_by("aa-1", &[&a.config, &a.layer, &a.manifest]);
    expected.extend(owed_by("bb-1", &[&b.config, &b.layer, &b.manifest]));
    assert_eq!(owed(&h), expected);

    go.send(()).unwrap();
    a_pass.await.unwrap();
    // A retired its batch only
    assert_eq!(
        owed(&h),
        owed_by("bb-1", &[&b.config, &b.layer, &b.manifest])
    );
    assert!(h.registry.stores(&a.config));
    let mut later = b.own(&h);
    later.insert(b.config.clone(), h.registry.size(&b.config));

    pass(&h).await;
    for d in later.keys() {
        assert!(!h.registry.stores(d), "{d}");
    }
    assert!(owed(&h).is_empty());
    let lines = [started(&own), freed(&own), END.into()];
    let lines2 = [started(&later), freed(&later), END.into()];
    assert_eq!(h.said(), [lines, lines2].concat());
}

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

#[tokio::test]
async fn an_unresolved_link_scan_is_named_kept_owed_and_freed_by_a_later_pass() {
    let h = harness(NAMED);
    let aa = h.ready("aa", json!({})).await;
    let bb = h.ready("bb", json!({})).await;
    let (a, b) = (Own::of(&h, "aa-1", &aa), Own::of(&h, "bb-1", &bb));
    h.destroyed("aa").await;
    // the layer's links cannot be read: it alone stays owed
    h.registry
        .unreadable
        .lock()
        .unwrap()
        .insert(a.layer.clone(), "permission denied".into());
    let manifest = BTreeMap::from([(a.manifest.clone(), h.registry.size(&a.manifest))]);
    let layer = BTreeMap::from([(a.layer.clone(), h.registry.size(&a.layer))]);
    pass(&h).await;
    let unresolved = format!(
        "reclamation: the links of {} could not be read (permission denied); it stays owed for a later pass",
        a.layer
    );
    assert_eq!(
        h.said(),
        [unresolved, started(&manifest), freed(&manifest), END.into()]
    );
    assert_eq!(owed(&h), owed_by("aa-1", &[&a.layer]));
    assert!(h.registry.stores(&a.layer));

    // a scan that fails as a whole keeps everything owed
    h.registry.unreadable.lock().unwrap().clear();
    *h.registry.fail_scan.lock().unwrap() = true;
    pass(&h).await;
    let failed = h.said().last().unwrap().clone();
    assert!(
        failed.contains("the link scan failed") && failed.contains("1 digests stay owed"),
        "{failed}"
    );
    assert_eq!(owed(&h), owed_by("aa-1", &[&a.layer]));

    *h.registry.fail_scan.lock().unwrap() = false;
    pass(&h).await;
    assert_eq!(h.said()[5..], [started(&layer), freed(&layer), END.into()]);
    assert!(!h.registry.stores(&a.layer));
    assert!(h.registry.stores(&b.config));
    assert!(owed(&h).is_empty());
}

#[tokio::test]
async fn a_staging_whose_push_meets_a_reclamation_waits_and_ends_ready() {
    let h = harness(NAMED);
    h.ready("aa", json!({})).await;
    h.destroyed("aa").await;
    let go = h.registry.pause_free();
    let holder = Arc::new(h.new_ops());
    let run = {
        let ops = holder.clone();
        tokio::spawn(async move { sandcastle_server::reconcile(&ops).await })
    };
    h.registry.free_paused.notified().await;
    let pushes = h.registry.pushes.lock().unwrap().len();

    // created during the hold: it builds, and waits to push, longer than
    // any deadline of a call
    h.create("cc", json!({})).await.unwrap();
    let (_, cc) = h.spawn_run("cc", 1);
    for _ in 0..3 {
        h.clock.until_sleeping(1).await;
        h.advance(INTERVAL);
    }
    assert_eq!(h.registry.pushes.lock().unwrap().len(), pushes);
    go.send(()).unwrap();
    run.await.unwrap();
    assert_eq!(h.said().last().unwrap(), END);
    let ready = h.driven(cc).await.unwrap().unwrap();
    assert_eq!(ready.status, Status::Ready, "{:?}", ready.error);
    let c = Own::of(&h, "cc-1", &ready);
    assert!(h.registry.files("cc-1", &c.manifest).is_some());
    assert!(h.registry.stores(&c.config));
}

#[tokio::test]
async fn a_presence_check_cut_by_a_reclamation_that_ended_is_repeated() {
    let h = harness(NAMED);
    h.ready("aa", json!({})).await;
    h.destroyed("aa").await;
    h.create("cc", json!({})).await.unwrap();
    // cc's presence check is sent before any hold, and answered late
    let answer = h.registry.pause(Call::Contains);
    let (_, cc) = h.spawn_run("cc", 1);
    h.registry.trapped.notified().await;
    // a whole reclamation meanwhile: its stop cuts the check
    pass(&h).await;
    assert_eq!(h.said().last().unwrap(), END);
    answer.send(()).unwrap();
    let ready = cc.await.unwrap().unwrap();
    assert_eq!(ready.status, Status::Ready, "{:?}", ready.error);
}

#[tokio::test]
async fn an_unrelated_registry_failure_fails_the_step_as_before() {
    let h = harness(NAMED);
    h.create("cc", json!({})).await.unwrap();
    h.registry.trap(Call::Contains, Trap::Fail);
    let failed = h.run("cc", 1).await;
    assert_eq!(failed.status, Status::Failed);
    let error = failed.error.unwrap();
    assert!(
        error.message.contains("500 Internal Server Error"),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_presence_check_failing_during_a_hold_waits_it_out_past_its_deadline_and_is_repeated() {
    let h = harness(NAMED);
    h.ready("aa", json!({})).await;
    h.destroyed("aa").await;
    h.create("cc", json!({})).await.unwrap();
    // cc's presence check is sent before any hold, and answered late
    let answer = h.registry.pause(Call::Contains);
    let (_, cc) = h.spawn_run("cc", 1);
    h.registry.trapped.notified().await;
    // a reclamation stops the registry, its collector held
    let collector = h.registry.pause_collector();
    let holder = Arc::new(h.new_ops());
    let run = {
        let ops = holder.clone();
        tokio::spawn(async move { sandcastle_server::reconcile(&ops).await })
    };
    h.registry.collector_paused.notified().await;
    // the check fails, cut by the stop, and waits out the hold for a
    // minute, past its 20s deadline
    answer.send(()).unwrap();
    for _ in 0..3 {
        h.clock.until_sleeping(1).await;
        h.advance(30);
    }
    assert!(!cc.is_finished());
    collector.send(()).unwrap();
    run.await.unwrap();
    assert_eq!(h.said().last().unwrap(), END);
    let ready = h.driven(cc).await.unwrap().unwrap();
    assert_eq!(ready.status, Status::Ready, "{:?}", ready.error);
}

#[tokio::test]
async fn a_push_after_its_data_was_freed_stores_it_again() {
    let h = harness(NAMED);
    let first = h.ready("aa", json!({})).await;
    let a = Own::of(&h, "aa-1", &first);
    h.destroyed("aa").await;
    pass(&h).await;
    for d in [&a.layer, &a.manifest, &a.config] {
        assert!(!h.registry.stores(d), "{d}");
    }
    let again = h.ready("aa", json!({})).await;
    assert!(again.builds["site"].built);
    assert_eq!(again.builds["site"].digest, a.manifest);
    for d in [&a.layer, &a.manifest, &a.config] {
        assert!(h.registry.stores(d), "{d}");
    }
    assert!(h.registry.files("aa-3", &a.manifest).is_some());
}
