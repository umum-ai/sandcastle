//! Sweeping asset bundles (milestone 11; `docs/removal.md`, the
//! sweeper): an asset's sweep record, the holds of every path that gives it
//! to a journal (each followed by a check that the registry holds it), its
//! pins, and a removal by digest that goes past a point of no return
//! (*deleting*) only while no hold landed, is finished only by its remover
//! or, once that is confirmed dead and one interval passed, by a later pass,
//! and never leaves a holder's artifact deleted. Each case is of one live
//! incarnation (milestone 12): an update replaced the asset, and the old one
//! is swept (its manifest alone) past its grace while the staging lives.

use crate::common;

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use common::{
    Call, FakeDocker, Harness, INTERVAL, REGISTRY, TTL, Trap, assets_config, block, empty_config,
};
use sandcastle_core::{
    bundles,
    ops::Ops,
    providers::Registry,
    staging::{Journal, ResultBlock, Status},
    store::Store,
    sweep::{self, Record},
};
use serde_json::{Value, json};

const STAGED: &str = "{STAGING: '{name}'}";
const FIXED: &str = "{STAGING: everyone}";
const GRACE: u64 = 2 * TTL;

fn harness(args: &str) -> Harness {
    Harness::with_config("test", Arc::<FakeDocker>::default(), &assets_config(args))
}

/// One pass of `sandcastle reconcile` on the harness's Ops.
async fn pass(h: &Harness) -> Vec<String> {
    sandcastle_server::reconcile(&h.ops).await
}

/// A pass of its own Ops (a process of its own), as a task: its process id.
fn spawn_pass(h: &Harness) -> (String, tokio::task::JoinHandle<Vec<String>>) {
    let ops = Arc::new(h.new_ops());
    (ops.me.clone(), spawn_pass_of(&ops))
}

/// A pass of `ops`, as a task.
fn spawn_pass_of(ops: &Arc<Ops>) -> tokio::task::JoinHandle<Vec<String>> {
    let ops = ops.clone();
    tokio::spawn(async move { sandcastle_server::reconcile(&ops).await })
}

/// How long the core waits for a registry's answer, in seconds.
const ANSWER: u64 = sweep::REGISTRY_ANSWER.as_secs();

/// The incarnation of `aa`, created at seq 1, kept live by updates.
const INC: &str = "aa-1";

fn reference(h: &Harness, inc: &str, digest: &str) -> String {
    format!("{REGISTRY}/sandcastle/{}-i/{inc}@{digest}", h.instance)
}

/// The sweep line of the asset `digest` of `aa`, last held at `seq`.
fn line(h: &Harness, digest: &str, seq: u64) -> String {
    let reference = reference(h, INC, digest);
    format!("swept asset {reference}; last held by aa seq {seq}")
}

/// The lines of a pass that name the asset `digest`.
fn naming(lines: &[String], digest: &str) -> Vec<String> {
    let named = lines.iter().filter(|l| l.contains(digest));
    named.cloned().collect()
}

fn swept(lines: &[String]) -> Vec<String> {
    let sweep = |l: &&String| l.starts_with("swept ") || l.starts_with("untagged image ");
    lines.iter().filter(sweep).cloned().collect()
}

fn record(h: &Harness, digest: &str) -> Option<Record> {
    let read = sweep::read(&*h.store, &sweep::asset_key(INC, digest)).unwrap();
    read.map(|(_, r)| r)
}

fn holds(entries: &[(&str, u64)]) -> BTreeMap<String, u64> {
    entries.iter().map(|(n, s)| ((*n).into(), *s)).collect()
}

/// The `builds/` entries that name `digest`.
fn entries_naming(h: &Harness, digest: &str) -> Vec<String> {
    let keys = h.store.list("builds/").unwrap();
    let named = keys.into_iter().filter(|k| {
        let entry = h.store.get(k).unwrap().unwrap();
        serde_json::from_slice::<Value>(&entry.value).unwrap()["digest"] == digest
    });
    named.collect()
}

async fn of_kind(h: &Harness, name: &str, seq: u64, kind: &str) -> Vec<Value> {
    let logs = h.logs(name, seq).await.unwrap();
    let events = logs["events"].as_array().unwrap().clone();
    events.into_iter().filter(|e| e["event"] == kind).collect()
}

/// The page the staging's site answers.
async fn page(h: &Harness, name: &str) -> String {
    use sandcastle_core::providers::Prober;
    let result = block(h.get(name).await.unwrap());
    h.targets.get(&result.urls["site"]).await.unwrap().body
}

/// The registry's log: its pushes and its deletes, in order.
fn log(h: &Harness) -> Vec<String> {
    h.registry.log.lock().unwrap().clone()
}

/// The overrides of an update to another site: another asset than
/// `main`'s.
fn second() -> Value {
    json!({"site": "second"})
}

/// Admits an update of `aa` with `overrides` and runs it to its end: its
/// result and seq.
async fn update(h: &Harness, overrides: Value) -> (ResultBlock, u64) {
    let handle = h.create("aa", overrides).await.unwrap();
    let seq = handle["seq"].as_u64().unwrap();
    (h.run("aa", seq).await, seq)
}

/// `aa` ready with its site's asset (seq 1), then updated to another site
/// (seq 2, ready): the first asset is referenced no more (its hold lapsed),
/// and a pass finds it so. Its digest.
async fn replaced(h: &Harness) -> String {
    let ready = h.ready("aa", json!({})).await;
    let (second, _) = update(h, second()).await;
    assert_eq!(second.status, Status::Ready, "{:?}", second.error);
    assert_eq!(swept(&pass(h).await), [] as [String; 0]);
    ready.builds["site"].digest.clone()
}

/// Moves the clock on to `at` seconds, `aa` updated with `overrides`
/// before each TTL ends and once there: it stays live. Its last update was
/// admitted at most an interval ago.
async fn live_until(h: &Harness, at: u64, overrides: Value) {
    while h.now().as_secs() < at {
        h.advance((at - h.now().as_secs()).min(TTL - INTERVAL));
        update(h, overrides.clone()).await;
    }
}

/// The same as [`replaced`], `aa` kept live past the asset's grace: the
/// next pass removes it.
async fn due(h: &Harness) -> String {
    let digest = replaced(h).await;
    live_until(h, h.now().as_secs() + GRACE + 1, second()).await;
    digest
}

/// Moves the clock to `at` seconds.
fn advance_to(h: &Harness, at: u64) {
    h.advance(at - h.now().as_secs());
}

/// Passes every interval while the clock is at most `until`, `aa` updated
/// with `overrides` every third interval (so before its TTL ends: its last
/// update was admitted at most an interval ago): none removes the asset
/// `digest`, which the registry keeps holding.
async fn kept_until(h: &Harness, digest: &str, until: u64, overrides: Value) {
    for n in 1.. {
        if h.now().as_secs() > until {
            break;
        }
        h.advance(INTERVAL);
        if n % 3 == 0 {
            update(h, overrides.clone()).await;
        }
        let lines = pass(h).await;
        assert!(naming(&lines, digest).is_empty(), "{lines:?}");
        assert!(h.registry.holds(INC, digest));
    }
    assert_eq!(h.registry.deletes(), [] as [String; 0]);
}

#[tokio::test]
async fn an_update_back_to_the_replaced_asset_within_its_grace_hits_it_and_a_later_replay_holds_and_pulls_it()
 {
    let h = harness(STAGED);
    let digest = replaced(&h).await;
    let deadline = h.now().as_secs() + GRACE;
    live_until(&h, deadline - 2 * INTERVAL, second()).await;
    let (again, seq) = update(&h, json!({})).await;
    let site = &again.builds["site"];
    assert_eq!((&site.digest, site.built), (&digest, false));
    assert_eq!(
        of_kind(&h, "aa", seq, "asset_pushed").await,
        [] as [serde_json::Value; 0]
    );
    assert_eq!(record(&h, &digest).unwrap().holds, holds(&[("aa", seq)]));
    kept_until(&h, &digest, deadline + 1, json!({})).await;

    // an update whose execution died in its apply: its replay holds the
    // record its pending bundle pins, pulls the asset and applies
    let update = h.create("aa", json!({"hello": "feature"})).await.unwrap();
    let seq = update["seq"].as_u64().unwrap();
    h.crash_at("after-pending", "aa", seq).await;
    let key = sweep::asset_key(INC, &digest);
    let before = h.store.get(&key).unwrap().unwrap().generation;
    pass(&h).await;
    let pulls = h.registry.pulls.lock().unwrap().len();
    let replayed = h.run("aa", seq).await;
    assert_eq!(replayed.status, Status::Ready, "{:?}", replayed.error);
    assert!(h.store.get(&key).unwrap().unwrap().generation > before);
    assert_eq!(record(&h, &digest).unwrap().holds, holds(&[("aa", seq)]));
    assert_eq!(
        &h.registry.pulls.lock().unwrap()[pulls..],
        std::slice::from_ref(&digest)
    );
    assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
}

#[tokio::test]
async fn an_older_bundle_its_journal_still_lists_keeps_the_asset() {
    let h = harness(STAGED);
    let ready = h.ready("aa", json!({})).await;
    let digest = ready.builds["site"].digest.clone();
    // an update to another asset whose apply fails: the journal lists its
    // bundle and the older one, which names the asset
    *h.iac.fail.lock().unwrap() = Some("Error: port is already allocated".into());
    let (failed, _) = update(&h, second()).await;
    assert_eq!(failed.error.unwrap().step, "apply");
    let journal = h.store.get("journal/aa").unwrap().unwrap();
    let journal: Journal = serde_json::from_slice(&journal.value).unwrap();
    assert_eq!(journal.bundles.len(), 2);
    let older = bundles::read(&*h.store, INC, &journal.bundles[0]).unwrap();
    assert_eq!(older.inputs.assets["site"], digest);
    // past a grace, the same update failing again before each TTL ends
    let until = h.now().as_secs() + GRACE + INTERVAL;
    kept_until(&h, &digest, until, second()).await;
}

#[tokio::test]
async fn a_failed_staging_that_is_not_destroyed_keeps_the_asset_it_hit() {
    let h = harness(STAGED);
    let digest = replaced(&h).await;
    let deadline = h.now().as_secs() + GRACE;
    live_until(&h, deadline - 2 * INTERVAL, second()).await;
    // back to the first site, whose asset is a hit; hello fails after the
    // build, and so does the staging: no later seq ends ready
    *h.iac.fail.lock().unwrap() = Some("Error: hello: port is already allocated".into());
    let overrides = json!({"hello": "feature"});
    let (failed, _) = update(&h, overrides.clone()).await;
    assert_eq!(failed.status, Status::Failed);
    let site = &failed.builds["site"];
    assert_eq!((&site.digest, site.built), (&digest, false));
    kept_until(&h, &digest, deadline + GRACE, overrides).await;
}

#[tokio::test]
async fn an_update_of_another_service_reuses_the_asset_which_outlives_any_number_of_passes() {
    let h = harness(STAGED);
    let ready = h.ready("aa", json!({})).await;
    let digest = ready.builds["site"].digest.clone();
    let overrides = json!({"hello": "feature"});
    let (update, seq) = update(&h, overrides.clone()).await;
    let site = &update.builds["site"];
    assert_eq!((&site.digest, site.built), (&digest, false));
    assert_eq!(
        of_kind(&h, "aa", seq, "asset_pushed").await,
        [] as [serde_json::Value; 0]
    );
    assert_eq!(record(&h, &digest).unwrap().holds, holds(&[("aa", seq)]));
    let until = h.now().as_secs() + 3 * GRACE;
    kept_until(&h, &digest, until, overrides).await;
    assert_eq!(h.registry.pushes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn serve_and_sandcastle_reconcile_both_sweep_assets_deleting_the_manifest_alone() {
    // serve's background loop, a pass every interval
    let h = harness(STAGED);
    let ready = h.ready("aa", json!({})).await;
    let digest = ready.builds["site"].digest.clone();
    update(&h, second()).await;
    let serve = h.serve_background();
    h.clock.until_sleeping(1).await;
    let found = h.now().as_secs();
    for n in 1.. {
        if h.now().as_secs() + INTERVAL > found + GRACE {
            break;
        }
        h.tick().await;
        if n % 3 == 0 {
            update(&h, second()).await;
        }
        assert!(h.registry.holds(INC, &digest));
    }
    h.tick().await;
    assert!(!h.registry.holds(INC, &digest));
    assert!(record(&h, &digest).is_none());
    assert_eq!(entries_naming(&h, &digest), [] as [String; 0]);
    serve.abort();

    // serve stopped, `sandcastle reconcile` past the grace prints the line
    let h = harness(STAGED);
    let digest = replaced(&h).await;
    let [layer, config] = h.registry.blobs_of(INC, &digest);
    live_until(&h, h.now().as_secs() + GRACE + 1, second()).await;
    h.executor.kill(&h.ops.me);
    let lines = sandcastle_server::reconcile(&h.new_ops()).await;
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
    assert!(!h.registry.holds(INC, &digest));
    // the manifest alone: a live sweep deletes no blob, and the artifact
    // the staging runs, which shares the config blob, pulls whole
    assert_eq!(h.registry.blob_deletes(), [] as [String; 0]);
    assert!(h.registry.has_blob(INC, &layer) && h.registry.has_blob(INC, &config));
    assert_eq!(config, empty_config());
    let site = block(h.get("aa").await.unwrap()).builds["site"]
        .digest
        .clone();
    assert_eq!(h.registry.blobs_of(INC, &site)[1], config);
    assert!(h.registry.files(INC, &site).is_some());
    let dest = tempfile::tempdir().unwrap();
    h.registry.pull(INC, &site, dest.path()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hit_on_an_entry_its_paused_removal_marked_builds_and_pushes_and_the_removal_loses() {
    let h = harness(STAGED);
    let digest = due(&h).await;
    let entry = entries_naming(&h, &digest).remove(0);
    let gated = entry.clone();
    let release = h.store.hold_delete(move |k| k == gated);
    let (_, removal) = spawn_pass(&h);
    h.store.entered.notified().await;
    // marked, naming the entry; not deleting
    let marked = record(&h, &digest).unwrap();
    assert!(marked.removing.unwrap().keys.contains_key(&entry));
    assert!(marked.deleting.is_none());

    // an update back to the first site
    let (again, seq) = update(&h, json!({})).await;
    let site = &again.builds["site"];
    assert_eq!((&site.digest, site.built), (&digest, true));
    assert_eq!(of_kind(&h, "aa", seq, "asset_pushed").await.len(), 1);
    release.send(()).unwrap();
    let lines = removal.await.unwrap();
    assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
    assert_eq!(h.registry.deletes(), [] as [String; 0]);
    assert!(h.registry.holds(INC, &digest));
    let kept = record(&h, &digest).unwrap();
    assert_eq!((kept.removing, kept.holds), (None, holds(&[("aa", seq)])));
    assert_eq!(entries_naming(&h, &digest), [entry]);
    assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
}

/// Admits an update of `aa` with no overrides (back to the first site and
/// its asset), not run: its seq.
async fn back(h: &Harness) -> u64 {
    let handle = h.create("aa", json!({})).await.unwrap();
    handle["seq"].as_u64().unwrap()
}

#[tokio::test]
async fn a_holder_meeting_deleting_waits_then_pushes_again_after_the_delete_and_serves() {
    let h = harness(STAGED);
    let digest = due(&h).await;
    let pushes = h.registry.pushes.lock().unwrap().len();
    let release = h.registry.pause(Call::Delete);
    let (remover, removal) = spawn_pass(&h);
    h.registry.trapped.notified().await;
    assert_eq!(record(&h, &digest).unwrap().deleting.unwrap().by, remover);

    let seq = back(&h).await;
    let (_, run) = h.spawn_run("aa", seq);
    // it built and pushed, and waits on the clock to take its hold (beside
    // the remover's deadline for an answer)
    h.clock.until_sleeping(2).await;
    h.advance(5);
    h.clock.until_sleeping(2).await;
    assert!(!run.is_finished());
    assert_eq!(h.registry.pushes.lock().unwrap().len(), pushes + 1);

    release.send(()).unwrap();
    let lines = removal.await.unwrap();
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
    let result = h.driven(run).await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert!(result.builds["site"].built);
    let deleted = format!("deleted {}", reference(&h, INC, &digest));
    assert_eq!(h.registry.deletes(), std::slice::from_ref(&deleted));
    let log = log(&h);
    let at = log.iter().position(|l| *l == deleted).unwrap();
    assert_eq!(log[at + 1..], [format!("pushed {digest}")]);
    assert!(h.registry.holds(INC, &digest));
    assert_eq!(record(&h, &digest).unwrap().holds, holds(&[("aa", seq)]));
    assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
}

/// The registry's log of `digest` alone.
fn log_of(h: &Harness, digest: &str) -> Vec<String> {
    log(h).into_iter().filter(|l| l.contains(digest)).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_build_paused_between_its_push_and_its_hold_while_its_digest_is_removed_pushes_again() {
    let h = harness(STAGED);
    let digest = due(&h).await;
    // another builder version: another key of the same files, a miss
    *h.builder.version.lock().unwrap() = "fake-builder 2".into();
    let key = sweep::asset_key(INC, &digest);
    let release = h.store.hold(move |k, _| k == key);
    let earlier = h.registry.pushes.lock().unwrap().len();
    let seq = back(&h).await;
    let (_, run) = h.spawn_run("aa", seq);
    h.store.entered.notified().await;
    assert_eq!(h.registry.pushes.lock().unwrap().len(), earlier + 1);

    let lines = pass(&h).await;
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
    assert!(!h.registry.holds(INC, &digest));
    release.send(()).unwrap();
    let result = run.await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let pushed = format!("pushed {digest}");
    let deleted = format!("deleted {}", reference(&h, INC, &digest));
    assert_eq!(
        log_of(&h, &digest),
        [&pushed, &pushed, &deleted, &pushed].map(String::clone)
    );
    assert!(h.registry.holds(INC, &digest));
    assert_eq!(entries_naming(&h, &digest).len(), 1);
    assert_eq!(record(&h, &digest).unwrap().holds, holds(&[("aa", seq)]));
    assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recovered_attempt_paused_between_its_find_and_its_hold_while_its_digest_is_removed_builds_again()
 {
    let h = harness(STAGED);
    let digest = replaced(&h).await;
    let found = h.now().as_secs();
    live_until(&h, found + GRACE - 2 * INTERVAL, second()).await;
    *h.builder.version.lock().unwrap() = "fake-builder 2".into();
    let builds = h.builder.builds.lock().unwrap().len();
    let seq = back(&h).await;
    // its push is in the registry, its answer lost with the execution
    let earlier = h.registry.pushes.lock().unwrap().len();
    h.crash_at("mid-push", "aa", seq).await;
    assert_eq!(h.registry.pushes.lock().unwrap().len(), earlier + 1);
    pass(&h).await;
    let key = sweep::asset_key(INC, &digest);
    let release = h.store.hold(move |k, _| k == key);
    let (_, run) = h.spawn_run("aa", seq);
    h.store.entered.notified().await;
    let taken = of_kind(&h, "aa", seq, "claim_taken").await;
    assert_eq!(taken[0]["found"], "finished");

    advance_to(&h, found + GRACE + 1);
    let lines = pass(&h).await;
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
    assert!(!h.registry.holds(INC, &digest));
    release.send(()).unwrap();
    let result = run.await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    // the crashed attempt's asset build, then the one after the removal
    let all = h.builder.builds.lock().unwrap().clone();
    let assets = all[builds..].iter().filter(|b| b.request.target.is_some());
    assert_eq!(assets.count(), 2);
    let pushed = format!("pushed {digest}");
    let deleted = format!("deleted {}", reference(&h, INC, &digest));
    assert_eq!(
        log_of(&h, &digest),
        [&pushed, &pushed, &deleted, &pushed].map(String::clone)
    );
    assert!(h.registry.holds(INC, &digest));
    assert_eq!(entries_naming(&h, &digest).len(), 1);
    assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
}

#[tokio::test]
async fn a_live_remover_is_never_taken_over_and_a_liveness_probe_that_cannot_tell_counts_as_alive()
{
    let h = harness(STAGED);
    let digest = due(&h).await;
    let release = h.registry.pause(Call::Delete);
    let a = Arc::new(h.new_ops());
    let removal = spawn_pass_of(&a);
    h.registry.trapped.notified().await;
    let seq = back(&h).await;
    let (_, run) = h.spawn_run("aa", seq);
    h.clock.until_sleeping(2).await;

    // its delete unanswered, A's pass ends; A lives and the removal stays its own
    h.advance(ANSWER);
    let lines = removal.await.unwrap();
    assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
    let deleting = record(&h, &digest).unwrap().deleting.unwrap();
    assert_eq!(
        (&deleting.by, deleting.unanswered),
        (&a.me, Some(deleting.at))
    );

    // far past the interval (within the recreated staging's TTL), another
    // Ops's passes: one whose probe cannot tell, one that finds it alive
    h.advance(3 * INTERVAL);
    let other = h.new_ops();
    for fails in [true, false] {
        if fails {
            h.executor.alive_fails.lock().unwrap().insert(a.me.clone());
        }
        h.clock.until_sleeping(1).await;
        let lines = sandcastle_server::reconcile(&other).await;
        assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
        assert_eq!(h.registry.deletes(), [] as [String; 0]);
        assert_eq!(record(&h, &digest).unwrap().deleting.unwrap().by, a.me);
        assert!(!run.is_finished());
    }
    assert!(h.executor.alive_fails.lock().unwrap().is_empty());

    // A's delete lands; A's next pass finds the digest absent and finishes
    release.send(()).unwrap();
    while h.registry.deletes().is_empty() {
        tokio::task::yield_now().await;
    }
    let lines = sandcastle_server::reconcile(&a).await;
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
    let result = h.driven(run).await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let at = reference(&h, INC, &digest);
    let (deleted, absent) = (format!("deleted {at}"), format!("absent {at}"));
    assert_eq!(h.registry.deletes(), [&deleted, &absent].map(String::clone));
    let log = log(&h);
    let at = log.iter().position(|l| *l == deleted).unwrap();
    assert_eq!(log[at + 1..], [absent, format!("pushed {digest}")]);
    assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
}

#[tokio::test]
async fn an_unanswered_delete_keeps_its_removal_unfinished_until_one_interval_past_it() {
    let h = harness(STAGED);
    let digest = due(&h).await;
    let release = h.registry.pause(Call::Delete);
    let a = Arc::new(h.new_ops());
    let removal = spawn_pass_of(&a);
    h.registry.trapped.notified().await;
    let seq = back(&h).await;
    let (_, run) = h.spawn_run("aa", seq);
    h.clock.until_sleeping(2).await;
    let sent = record(&h, &digest).unwrap().deleting.unwrap().at.as_secs();
    advance_to(&h, sent + ANSWER);
    assert_eq!(naming(&removal.await.unwrap(), &digest), [] as [String; 0]);
    let unanswered = record(&h, &digest).unwrap().deleting.unwrap().unanswered;
    assert_eq!(unanswered, Some(Duration::from_secs(sent)));

    // within one interval of it, A's next delete is answered, yet the
    // removal stays deleting and the holder waits: the first may still land
    h.advance(5);
    let lines = sandcastle_server::reconcile(&a).await;
    assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
    h.advance(1);
    h.clock.until_sleeping(1).await;
    assert!(record(&h, &digest).unwrap().deleting.is_some());
    assert!(!run.is_finished());
    let at = reference(&h, INC, &digest);
    let (deleted, absent) = (format!("deleted {at}"), format!("absent {at}"));
    assert_eq!(h.registry.deletes(), std::slice::from_ref(&deleted));

    // it lands; past one interval of it, A finishes the removal
    release.send(()).unwrap();
    while h.registry.deletes().len() < 2 {
        tokio::task::yield_now().await;
    }
    advance_to(&h, sent + INTERVAL + 1);
    h.clock.until_sleeping(1).await;
    let lines = sandcastle_server::reconcile(&a).await;
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
    let result = h.driven(run).await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let log = log(&h);
    let at = log.iter().position(|l| *l == deleted).unwrap();
    let tail = [&absent, &absent, &format!("pushed {digest}")].map(String::clone);
    assert_eq!(log[at + 1..], tail);
    assert!(h.registry.holds(INC, &digest));
    assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
}

#[tokio::test]
async fn a_dead_removers_deleting_is_taken_up_only_past_one_interval_and_a_waiting_holder_proceeds()
{
    for point in ["sweep-after-deleting", "sweep-after-registry-delete"] {
        let h = harness(STAGED);
        let digest = due(&h).await;
        let reached = h.faults.arm(point);
        let (remover, removal) = spawn_pass(&h);
        reached.await.unwrap();
        removal.abort();
        h.executor.kill(&remover);
        let since = record(&h, &digest).unwrap().deleting.unwrap().at.as_secs();
        let seq = back(&h).await;
        let (_, run) = h.spawn_run("aa", seq);
        h.clock.until_sleeping(1).await;

        // dead for one interval: not taken up
        advance_to(&h, since + INTERVAL);
        h.clock.until_sleeping(1).await;
        let lines = pass(&h).await;
        assert!(naming(&lines, &digest).is_empty(), "{point}: {lines:?}");
        assert_eq!(record(&h, &digest).unwrap().deleting.unwrap().by, remover);
        let sent = h.registry.deletes().len();
        assert_eq!(sent, usize::from(point == "sweep-after-registry-delete"));
        assert!(!run.is_finished());

        // past it: taken up and finished, with one line
        h.advance(1);
        h.clock.until_sleeping(1).await;
        let lines = pass(&h).await;
        assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)], "{point}");
        assert_eq!(h.registry.deletes().len(), sent + 1, "{point}");
        let result = h.driven(run).await.unwrap().unwrap();
        assert_eq!(result.status, Status::Ready, "{point}: {:?}", result.error);
        assert_eq!(log(&h).last().unwrap(), &format!("pushed {digest}"));
        assert!(h.registry.holds(INC, &digest));
        assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
    }
}

#[tokio::test]
async fn a_delete_answered_after_its_remover_died_lands_before_a_holder_pushes_again() {
    let h = harness(STAGED);
    let digest = due(&h).await;
    h.registry
        .trap(Call::Delete, Trap::Delay(Duration::from_secs(20)));
    let (remover, removal) = spawn_pass(&h);
    h.registry.trapped.notified().await;
    removal.abort();
    h.executor.kill(&remover);
    let since = record(&h, &digest).unwrap().deleting.unwrap().at.as_secs();
    let seq = back(&h).await;
    let (_, run) = h.spawn_run("aa", seq);
    // the holder and the delete in flight
    h.clock.until_sleeping(2).await;
    let lines = pass(&h).await;
    assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
    assert_eq!(h.registry.deletes(), [] as [String; 0]);

    // the delete is answered: it drops the digest, the holder's push too
    advance_to(&h, since + 20);
    while h.registry.deletes().is_empty() {
        tokio::task::yield_now().await;
    }
    h.clock.until_sleeping(1).await;
    assert!(!h.registry.holds(INC, &digest));
    assert!(!run.is_finished());

    // past one interval the removal is taken up; its delete answers 404, done
    advance_to(&h, since + INTERVAL + 1);
    h.clock.until_sleeping(1).await;
    let lines = pass(&h).await;
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
    let result = h.driven(run).await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let (pushed, at) = (format!("pushed {digest}"), reference(&h, INC, &digest));
    let (deleted, absent) = (format!("deleted {at}"), format!("absent {at}"));
    assert_eq!(
        log_of(&h, &digest),
        [&pushed, &pushed, &deleted, &absent, &pushed].map(String::clone)
    );
    assert!(h.registry.holds(INC, &digest));
}

#[tokio::test]
async fn a_retried_delete_is_timed_from_its_own_dispatch_so_its_remover_dying_after_it_waits_one_interval()
 {
    let h = harness(STAGED);
    let digest = due(&h).await;
    h.registry.trap(Call::Delete, Trap::Fail);
    let a = Arc::new(h.new_ops());
    let lines = sandcastle_server::reconcile(&a).await;
    assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
    let seq = back(&h).await;
    let (_, run) = h.spawn_run("aa", seq);
    h.clock.until_sleeping(1).await;

    // past one interval of the first, A retries; the retry is in flight
    // when A dies
    h.advance(INTERVAL + 5);
    h.registry
        .trap(Call::Delete, Trap::Delay(Duration::from_secs(20)));
    let removal = spawn_pass_of(&a);
    h.registry.trapped.notified().await;
    removal.abort();
    h.executor.kill(&a.me);
    let sent = record(&h, &digest).unwrap().deleting.unwrap().at.as_secs();
    assert_eq!(sent, h.now().as_secs());
    h.clock.until_sleeping(2).await;
    h.advance(1);
    h.clock.until_sleeping(2).await;
    let lines = pass(&h).await;
    assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
    assert_eq!(record(&h, &digest).unwrap().deleting.unwrap().by, a.me);
    assert!(!run.is_finished());

    // the retry lands; past one interval of it the removal is taken up
    advance_to(&h, sent + 20);
    while h.registry.deletes().is_empty() {
        tokio::task::yield_now().await;
    }
    advance_to(&h, sent + INTERVAL + 1);
    h.clock.until_sleeping(1).await;
    let lines = pass(&h).await;
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
    let result = h.driven(run).await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let (pushed, at) = (format!("pushed {digest}"), reference(&h, INC, &digest));
    let (deleted, absent) = (format!("deleted {at}"), format!("absent {at}"));
    assert_eq!(
        log_of(&h, &digest),
        [&pushed, &pushed, &deleted, &absent, &pushed].map(String::clone)
    );
    assert!(h.registry.holds(INC, &digest));
    assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
}

#[tokio::test]
async fn a_removal_crashed_at_any_step_is_finished_by_a_later_pass_with_one_line() {
    for point in [
        "sweep-after-mark",
        "sweep-after-entries",
        "sweep-after-deleting",
        "sweep-after-registry-delete",
    ] {
        let h = harness(STAGED);
        let digest = due(&h).await;
        let reached = h.faults.arm(point);
        let (remover, removal) = spawn_pass(&h);
        reached.await.unwrap();
        removal.abort();
        h.executor.kill(&remover);

        h.advance(INTERVAL + 1);
        let lines = pass(&h).await;
        assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)], "{point}");
        assert!(naming(&pass(&h).await, &digest).is_empty(), "{point}");
        assert!(!h.registry.holds(INC, &digest), "{point}");
        assert!(entries_naming(&h, &digest).is_empty(), "{point}");
        assert!(record(&h, &digest).is_none(), "{point}");
        // a removal past the registry delete finds the digest absent: done
        let deletes = h.registry.deletes();
        let absent = format!("absent {}", reference(&h, INC, &digest));
        let after = point == "sweep-after-registry-delete";
        assert_eq!(deletes.len(), 1 + usize::from(after), "{point}");
        assert_eq!(deletes.last() == Some(&absent), after, "{point}");
    }
}

#[tokio::test]
async fn a_removal_crashed_after_its_record_delete_leaves_no_entry_naming_the_digest_and_an_update_back_builds_it()
 {
    let h = harness(STAGED);
    let digest = due(&h).await;
    let reached = h.faults.arm("sweep-after-record-delete");
    let (remover, removal) = spawn_pass(&h);
    reached.await.unwrap();
    removal.abort();
    h.executor.kill(&remover);
    assert!(record(&h, &digest).is_none());
    assert_eq!(entries_naming(&h, &digest), [] as [String; 0]);
    assert!(!h.registry.holds(INC, &digest));
    // its line is lost; nothing is left to remove
    assert_eq!(naming(&pass(&h).await, &digest), [] as [String; 0]);

    let (again, seq) = update(&h, json!({})).await;
    let site = &again.builds["site"];
    assert_eq!((&site.digest, site.built), (&digest, true));
    assert_eq!(of_kind(&h, "aa", seq, "asset_pushed").await.len(), 1);
    assert!(h.registry.holds(INC, &digest));
    assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_ops_with_overlapping_passes_write_one_line_per_removal() {
    let h = harness(STAGED);
    let digest = due(&h).await;
    // A marks the asset and pauses before deleting its entry; B takes the
    // removal up and finishes it; A, released, finds it done
    let entry = entries_naming(&h, &digest).remove(0);
    let release = h.store.hold_delete(move |k| k == entry);
    let (_, a) = spawn_pass(&h);
    h.store.entered.notified().await;
    let b = sandcastle_server::reconcile(&h.new_ops()).await;
    release.send(()).unwrap();
    let a = a.await.unwrap();
    assert!(naming(&a, &digest).is_empty(), "{a:?}");
    assert_eq!(naming(&b, &digest), [line(&h, &digest, 1)]);
    // the bundle that named it and the asset, once each
    let mut lines = [swept(&a), swept(&b)].concat();
    assert_eq!(lines.len(), 2, "{lines:?}");
    lines.sort();
    lines.dedup();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(h.registry.deletes().len(), 1);
}

#[tokio::test]
async fn an_asset_stays_while_a_bundle_naming_it_remains_and_an_unreadable_bundle_stops_every_mark()
{
    // the removal of the bundle that names it fails: the asset stays, and
    // can be pulled
    let h = harness(STAGED);
    let digest = due(&h).await;
    let prefix = format!("bundles/{INC}/");
    let named = h.store.list(&prefix).unwrap().into_iter().find(|k| {
        let bundle = bundles::read(&*h.store, INC, &k[prefix.len()..]).unwrap();
        bundle.inputs.assets["site"] == digest
    });
    let bundle = named.unwrap();
    let refused = bundle.clone();
    drop(h.store.hold_delete(move |k| k == refused));
    let lines = pass(&h).await;
    assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
    assert!(h.store.get(&bundle).unwrap().is_some());
    assert!(record(&h, &digest).unwrap().removing.is_none());
    let dest = tempfile::tempdir().unwrap();
    h.registry.pull(INC, &digest, dest.path()).await.unwrap();
    // the bundle goes, then its asset in the same pass
    let lines = pass(&h).await;
    assert!(h.store.get(&bundle).unwrap().is_none());
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);

    // a stored bundle of the incarnation that cannot be read: no asset of
    // it is marked
    let h = harness(STAGED);
    let digest = due(&h).await;
    let unreadable = bundles::bundle_key(INC, "unreadable");
    h.store.put(&unreadable, b"{}", 0).unwrap();
    let lines = pass(&h).await;
    assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
    assert!(record(&h, &digest).unwrap().removing.is_none());
    assert!(h.registry.holds(INC, &digest));
    let generation = h.store.get(&unreadable).unwrap().unwrap().generation;
    h.store.delete(&unreadable, generation).unwrap();
    let lines = pass(&h).await;
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
}

#[tokio::test]
async fn only_recorded_digests_in_the_instance_repository_are_deleted() {
    let h = harness(STAGED);
    // artifacts pushed by hand, no record naming them: one in another
    // repository, one in the incarnation's under a tag of its own
    let push = async |inc: &str, page: &str, tag: &str| {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), page).unwrap();
        let blobs = |_: &[String], _: &str| Ok(());
        h.registry.push(inc, dir.path(), tag, &blobs).await.unwrap()
    };
    let elsewhere = push("elsewhere", "by hand\n", "by-hand").await;
    let foreign = push(INC, "by hand too\n", "by-hand").await;
    let digest = due(&h).await;
    let lines = pass(&h).await;
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
    for (inc, other) in [("elsewhere", &elsewhere), (INC, &foreign)] {
        assert_eq!(naming(&lines, other), [] as [String; 0]);
        assert!(h.registry.holds(inc, other), "{inc}");
        assert_eq!(h.registry.tagged(inc, "by-hand").as_ref(), Some(other));
        assert!(h.registry.files(inc, other).is_some(), "{inc}");
    }
    assert_eq!(
        h.registry.deletes(),
        [format!("deleted {}", reference(&h, INC, &digest))],
        "only the recorded digest, in its incarnation's repository"
    );
    assert_eq!(h.registry.blob_deletes(), [] as [String; 0]);
}

#[tokio::test]
async fn with_the_registry_down_a_hits_presence_check_fails_its_build_naming_the_reference() {
    let h = harness(FIXED);
    let ready = h.ready("aa", json!({})).await;
    let digest = ready.builds["site"].digest.clone();
    let builds = h.builder.builds.lock().unwrap().len();
    *h.registry.down.lock().unwrap() = true;
    // an update with the same inputs: every build a hit
    let (result, _) = update(&h, json!({})).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "build");
    assert!(
        error.message.contains(&reference(&h, INC, &digest)),
        "{}",
        error.message
    );
    assert!(
        error.message.contains(&format!("the registry {REGISTRY}")),
        "{}",
        error.message
    );
    // nothing built, the entry stays a hit
    assert_eq!(h.builder.builds.lock().unwrap().len(), builds);
    assert_eq!(h.registry.pushes.lock().unwrap().len(), 1);
    assert_eq!(entries_naming(&h, &digest).len(), 1);
}

#[tokio::test]
async fn a_presence_check_the_registry_never_answers_fails_its_build_naming_the_reference() {
    let h = harness(FIXED);
    let ready = h.ready("aa", json!({})).await;
    let digest = ready.builds["site"].digest.clone();
    let builds = h.builder.builds.lock().unwrap().len();
    let _silent = h.registry.pause(Call::Contains);
    let seq = back(&h).await;
    let (_, run) = h.spawn_run("aa", seq);
    h.registry.trapped.notified().await;
    h.clock.until_sleeping(1).await;
    h.advance(ANSWER);
    let result = h.driven(run).await.unwrap().unwrap();
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "build");
    let expected = format!("checking {}: ", reference(&h, INC, &digest));
    assert!(error.message.contains(&expected), "{}", error.message);
    assert!(error.message.contains("no answer"), "{}", error.message);
    assert_eq!(h.builder.builds.lock().unwrap().len(), builds);
    assert_eq!(h.registry.pushes.lock().unwrap().len(), 1);
    assert_eq!(entries_naming(&h, &digest).len(), 1);
}
