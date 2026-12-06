//! Removal with the staging (milestone 12; `docs/removal.md`,
//! "Removal with the staging", and `docs/reclaim.md`): a seq that
//! ends `destroyed` has everything of its incarnation's build removed by the
//! next reconciler pass, without the sweeper's grace: the image tags issued
//! for its builds (a claim's attempt tag too), its asset manifests, every
//! blob it pushed, its `builds/` entries in every state, its sweep records
//! and its bundles, one line each, while its events and logs stay. Another
//! staging, or the name created again, keeps all of its own.

use crate::common;

use std::{collections::BTreeSet, sync::Arc};

use common::{
    Call, FakeDocker, Harness, INTERVAL, PushError, REGISTRY, TTL, Trap, assets_config, block,
    empty_config, sha,
};
use sandcastle_core::{
    builds::{self, Entry},
    staging::{BuildRef, ResultBlock, Status},
    store::Store,
    sweep,
};
use serde_json::json;

/// The asset stage's build args: the same for every staging, so that two
/// stagings have equal inputs.
const FIXED: &str = "{STAGING: everyone}";

fn harness() -> Harness {
    Harness::with_config("test", Arc::<FakeDocker>::default(), &assets_config(FIXED))
}

async fn pass(h: &Harness) -> Vec<String> {
    sandcastle_server::reconcile(&h.ops).await
}

/// A pass of its own Ops (a process of its own), as a task: its process id.
fn spawn_pass(h: &Harness) -> (String, tokio::task::JoinHandle<Vec<String>>) {
    let ops = Arc::new(h.new_ops());
    let me = ops.me.clone();
    (
        me,
        tokio::spawn(async move { sandcastle_server::reconcile(&ops).await }),
    )
}

/// The lines of removals: `removed …`, and an image's untagging when it
/// stays with tags of others.
fn removed(lines: &[String]) -> Vec<String> {
    let removal = |l: &&String| l.starts_with("removed ") || l.starts_with("untagged image ");
    lines.iter().filter(removal).cloned().collect()
}

/// Every Store key of the incarnation `inc`: its build entries, bundles and
/// sweep records.
fn keys(h: &Harness, inc: &str) -> Vec<String> {
    let lists = ["builds/", "bundles/", "sweep/"].map(|p| h.store.list(&format!("{p}{inc}/")));
    lists.into_iter().flat_map(Result::unwrap).collect()
}

/// The tags issued for the images of `inc`, as its sweep records name them.
fn issued(h: &Harness, inc: &str) -> BTreeSet<String> {
    let records = h.store.list(&format!("sweep/{inc}/images/")).unwrap();
    let tags = records.iter().flat_map(|k| {
        let (_, record) = sweep::read(&*h.store, k).unwrap().unwrap();
        record.tags
    });
    tags.collect()
}

/// Every tag the Docker double shows on an image of this instance.
fn tags(h: &Harness) -> BTreeSet<String> {
    let images = h.docker.image_ls(&h.instance);
    images.into_iter().flat_map(|i| i.tags).collect()
}

fn reference(inc: &str, digest: &str) -> String {
    format!("{REGISTRY}/sandcastle/test-i/{inc}@{digest}")
}

fn tail(name: &str, seq: u64) -> String {
    format!("; of staging {name} created at seq {seq}")
}

/// What `inc` holds, to see it gone: its issued tags, its asset `digest`
/// and the blobs that artifact names.
struct Held {
    inc: String,
    tags: BTreeSet<String>,
    digest: String,
    blobs: [String; 2],
}

fn held(h: &Harness, inc: &str, ready: &ResultBlock) -> Held {
    let digest = ready.builds["site"].digest.clone();
    Held {
        inc: inc.into(),
        tags: issued(h, inc),
        blobs: h.registry.blobs_of(inc, &digest),
        digest,
    }
}

impl Held {
    /// Nothing of it is left: no tag, no manifest, no blob in its
    /// repository, no key in the Store.
    fn gone(&self, h: &Harness) {
        let inc = &self.inc;
        assert!(!self.tags.is_empty());
        assert!(self.tags.is_disjoint(&tags(h)), "{:?}", tags(h));
        assert!(!h.registry.holds(inc, &self.digest));
        for blob in &self.blobs {
            assert!(!h.registry.has_blob(inc, blob), "{blob}");
        }
        assert!(h.registry.repo(inc).blobs.is_empty());
        assert!(keys(h, inc).is_empty(), "{:?}", keys(h, inc));
    }

    /// All of it is still there, the asset pullable whole.
    fn kept(&self, h: &Harness) {
        assert!(self.tags.is_subset(&tags(h)), "{:?}", tags(h));
        assert!(h.registry.files(&self.inc, &self.digest).is_some());
        assert_ne!(keys(h, &self.inc), [] as [String; 0]);
    }
}

/// The page the staging's site answers.
async fn page(h: &Harness, name: &str) -> String {
    use sandcastle_core::providers::Prober;
    let result = block(h.get(name).await.unwrap());
    h.targets.get(&result.urls["site"]).await.unwrap().body
}

/// The claim of `inc`: its key and its attempt.
fn claim(h: &Harness, inc: &str) -> (String, String) {
    let keys = h.store.list(&format!("builds/{inc}/")).unwrap();
    keys.into_iter()
        .find_map(|k| match builds::read(&*h.store, &k).unwrap() {
            Some((_, Entry::Claimed { attempt, .. })) => Some((k, attempt)),
            _ => None,
        })
        .expect("a claim")
}

#[tokio::test]
async fn two_stagings_with_equal_inputs_each_build_and_destroying_one_leaves_the_other_whole() {
    let h = harness();
    let aa = h.ready("aa", json!({})).await;
    let bb = h.ready("bb", json!({})).await;
    for (name, result) in [("aa", &aa), ("bb", &bb)] {
        for (svc, build) in &result.builds {
            assert!(build.built, "{name} {svc}");
            let from = BuildRef {
                name: name.into(),
                seq: 1,
            };
            assert_eq!(build.from, from, "{name} {svc}");
        }
    }
    // equal inputs give equal artifacts, each with its own tags and in its
    // own repository
    assert_eq!(aa.builds["hello"].digest, bb.builds["hello"].digest);
    assert_eq!(aa.builds["site"].digest, bb.builds["site"].digest);
    let site = (&aa.builds["site"].reference, &bb.builds["site"].reference);
    assert_eq!(
        site,
        (
            &Some(reference("aa-1", &aa.builds["site"].digest)),
            &Some(reference("bb-1", &bb.builds["site"].digest))
        )
    );
    assert_eq!(h.registry.pushes.lock().unwrap().len(), 2);
    let (aa, bb) = (held(&h, "aa-1", &aa), held(&h, "bb-1", &bb));
    assert!(aa.tags.is_disjoint(&bb.tags));
    let bb_keys = keys(&h, "bb-1");

    h.destroyed("aa").await;
    let lines = removed(&pass(&h).await);
    aa.gone(&h);
    bb.kept(&h);
    assert_eq!(keys(&h, "bb-1"), bb_keys);
    assert!(
        lines.iter().all(|l| l.ends_with(&tail("aa", 1))),
        "{lines:#?}"
    );
    // an image both built stays with the other's tag
    let hello = &block(h.get("bb").await.unwrap()).builds["hello"].digest;
    let untagged = lines
        .iter()
        .find(|l| l.contains(&format!("image {hello} ")));
    let stays = format!("untagged image {hello} (");
    assert!(
        untagged.is_some_and(|l| l.starts_with(&stays) && l.contains("it stays, still tagged")),
        "{lines:#?}"
    );
    assert_eq!(block(h.get("bb").await.unwrap()).status, Status::Ready);
    assert!(page(&h, "bb").await.starts_with("<h1>everyone</h1>"));
}

#[tokio::test]
async fn a_recreated_name_builds_afresh_and_the_old_incarnations_late_removal_leaves_it_whole() {
    let h = harness();
    let first = h.ready("aa", json!({})).await;
    let old = held(&h, "aa-1", &first);
    h.destroyed("aa").await;
    // no pass ran: the old incarnation's entries are all still there
    assert_ne!(keys(&h, "aa-1"), [] as [String; 0]);
    let again = h.ready("aa", json!({})).await;
    assert_eq!((again.seq, again.status), (3, Status::Ready));
    for (svc, build) in &again.builds {
        assert!(build.built, "{svc}");
        assert_eq!(
            build.from,
            BuildRef {
                name: "aa".into(),
                seq: 3
            },
            "{svc}"
        );
    }
    let logs = h.logs("aa", 3).await.unwrap();
    let events = logs["events"].as_array().unwrap();
    let builds: Vec<_> = events
        .iter()
        .filter(|e| e["event"] == "image" || e["event"] == "asset")
        .collect();
    assert_eq!(builds.len(), 3);
    assert!(
        builds.iter().all(|e| e["image"]["built"] == true),
        "{builds:#?}"
    );
    let new = held(&h, "aa-3", &again);
    let new_keys = keys(&h, "aa-3");

    let lines = removed(&pass(&h).await);
    assert!(
        lines.iter().all(|l| l.ends_with(&tail("aa", 1))),
        "{lines:#?}"
    );
    old.gone(&h);
    new.kept(&h);
    assert_eq!(keys(&h, "aa-3"), new_keys);
    let good = block(h.get("aa").await.unwrap());
    assert_eq!(good.status, Status::Ready);
    let bundles = h.store.list("bundles/aa-3/").unwrap();
    assert_eq!(bundles.len(), 1);
    assert!(page(&h, "aa").await.starts_with("<h1>everyone</h1>"));
}

/// The lines of the removal of `aa`'s first incarnation, ready then
/// destroyed: one per tag-carrying image, image entry, bundle, asset and
/// blob.
fn expect_lines(lines: &[String], held: &Held) {
    let tail = tail("aa", 1);
    assert!(lines.iter().all(|l| l.ends_with(&tail)), "{lines:#?}");
    // two images and their two entries, the bundle, the asset, its two blobs
    assert_eq!(lines.len(), 8, "{lines:#?}");
    let asset = format!("removed asset {}{tail}", reference("aa-1", &held.digest));
    assert!(lines.contains(&asset), "{lines:#?}");
    for blob in &held.blobs {
        let blob = format!("removed blob {}{tail}", reference("aa-1", blob));
        assert!(lines.contains(&blob), "{lines:#?}");
    }
    assert!(held.blobs.contains(&empty_config()));
    let bundles = lines.iter().filter(|l| l.starts_with("removed bundle "));
    assert_eq!(bundles.count(), 1);
}

/// Events and full outputs of a removed staging still answer.
async fn history_answers(h: &Harness, seq: u64) {
    let logs = h.logs("aa", seq).await.unwrap();
    let events = logs["events"].as_array().unwrap();
    assert_ne!(events.as_slice(), [] as [serde_json::Value; 0]);
    let link = events
        .iter()
        .flat_map(|e| e["links"].as_array().cloned().unwrap_or_default())
        .find_map(|l| l.as_str().map(str::to_owned))
        .expect("a link");
    assert_eq!(h.open(&link).await.0, 200);
}

#[tokio::test]
async fn a_destroyed_staging_has_its_whole_build_removed_by_the_next_pass_one_line_each() {
    let h = harness();
    let ready = h.ready("aa", json!({})).await;
    let held = held(&h, "aa-1", &ready);
    let result = h.destroyed("aa").await;
    assert_eq!(result.status, Status::Destroyed);
    let lines = removed(&pass(&h).await);
    held.gone(&h);
    expect_lines(&lines, &held);
    let again = pass(&h).await;
    assert!(again[0].starts_with("nothing to do"), "{again:?}");
    history_answers(&h, 1).await;
    history_answers(&h, 2).await;
}

#[tokio::test]
async fn an_expired_staging_has_its_whole_build_removed_by_the_pass_after_its_destroy() {
    let h = harness();
    let ready = h.ready("aa", json!({})).await;
    let held = held(&h, "aa-1", &ready);
    h.advance(TTL);
    let queued = pass(&h).await;
    assert!(removed(&queued).is_empty(), "{queued:?}");
    let result = h.run("aa", 2).await;
    assert_eq!(result.status, Status::Destroyed);
    let lines = removed(&pass(&h).await);
    held.gone(&h);
    expect_lines(&lines, &held);
    history_answers(&h, 2).await;
}

#[tokio::test]
async fn an_asset_an_update_replaced_and_the_sweeper_removed_leaves_its_layer_until_the_destroy() {
    let h = harness();
    let first = h.ready("aa", json!({})).await;
    let old = first.builds["site"].digest.clone();
    let [old_layer, config] = h.registry.blobs_of("aa-1", &old);
    h.github.set_site("feature", &sha("site-feature"));
    let update = json!({"site": "feature"});
    let second = h.ready("aa", update.clone()).await;
    let new = second.builds["site"].digest.clone();
    assert_ne!(new, old);
    // kept live by updates before each TTL ends, none back to the old
    // content, until the sweeper removed the replaced asset
    let (start, mut updated, mut swept) = (h.now().as_secs(), h.now().as_secs(), Vec::new());
    while swept.is_empty() {
        assert!(h.now().as_secs() < start + 4 * TTL, "never swept");
        h.advance(INTERVAL);
        if h.now().as_secs() - updated >= 3 * INTERVAL {
            assert_eq!(h.ready("aa", update.clone()).await.status, Status::Ready);
            updated = h.now().as_secs();
        }
        let lines = pass(&h).await;
        swept = lines.into_iter().filter(|l| l.contains(&old)).collect();
    }
    let line = format!(
        "swept asset {}; last held by aa seq 1",
        reference("aa-1", &old)
    );
    assert_eq!(swept, [line]);
    assert!(h.now().as_secs() > start + 2 * TTL);
    // a live sweep deletes the manifest only: its blobs stay linked, and
    // the current artifact pulls whole, the config both share included
    assert!(!h.registry.holds("aa-1", &old));
    assert!(h.registry.has_blob("aa-1", &old_layer));
    assert!(h.registry.has_blob("aa-1", &config));
    assert!(h.registry.files("aa-1", &new).is_some());
    assert_eq!(block(h.get("aa").await.unwrap()).status, Status::Ready);
    assert!(page(&h, "aa").await.contains("site from feature"));

    let [new_layer, _] = h.registry.blobs_of("aa-1", &new);
    h.destroyed("aa").await;
    pass(&h).await;
    for blob in [&old_layer, &config, &new_layer] {
        assert!(!h.registry.has_blob("aa-1", blob), "{blob}");
    }
    assert!(h.registry.repo("aa-1").blobs.is_empty());
    assert_eq!(keys(&h, "aa-1"), [] as [String; 0]);
}

#[tokio::test]
async fn an_asset_push_interrupted_after_its_upload_leaves_no_blob_once_its_staging_is_destroyed() {
    let h = harness();
    *h.registry.push_error.lock().unwrap() = Some(PushError::Interrupted);
    h.create("aa", json!({})).await.unwrap();
    let failed = h.run("aa", 1).await;
    assert_eq!(failed.status, Status::Failed);
    assert_eq!(failed.error.unwrap().step, "build");
    *h.registry.push_error.lock().unwrap() = None;
    let repo = h.registry.repo("aa-1");
    assert!(repo.manifests.is_empty());
    assert_eq!(repo.blobs.len(), 2);
    // a failed staging that is not destroyed keeps what it has
    let before = keys(&h, "aa-1");
    for _ in 0..3 {
        h.advance(INTERVAL);
        assert_eq!(removed(&pass(&h).await), [] as [String; 0]);
    }
    assert_eq!(keys(&h, "aa-1"), before);
    assert_eq!(h.registry.repo("aa-1").blobs, repo.blobs);

    assert_eq!(h.destroyed("aa").await.status, Status::Destroyed);
    let lines = removed(&pass(&h).await);
    assert!(h.registry.repo("aa-1").blobs.is_empty());
    for blob in &repo.blobs {
        assert!(!h.registry.has_blob("aa-1", blob));
    }
    assert!(keys(&h, "aa-1").is_empty(), "{:?}", keys(&h, "aa-1"));
    let failed = lines.iter().filter(|l| l.contains("(failed attempt "));
    assert_eq!(failed.count(), 1, "{lines:#?}");
}

/// `aa`'s first execution killed with its asset pushed and its answer
/// lost, before any hold or entry names it: its claim's attempt and the
/// pushed digest.
async fn pushed_unheld(h: &Harness) -> (String, String) {
    h.create("aa", json!({})).await.unwrap();
    h.crash_at("mid-push", "aa", 1).await;
    let (key, attempt) = claim(h, "aa-1");
    let digest = h.registry.tagged("aa-1", &attempt).expect("pushed");
    assert_eq!(
        h.store.list("sweep/aa-1/assets/").unwrap(),
        [] as [String; 0]
    );
    assert!(matches!(
        builds::read(&*h.store, &key).unwrap(),
        Some((_, Entry::Claimed { .. }))
    ));
    (attempt, digest)
}

#[tokio::test]
async fn an_asset_pushed_before_its_hold_by_a_dead_execution_goes_with_its_destroyed_staging() {
    let h = harness();
    let (attempt, digest) = pushed_unheld(&h).await;
    let blobs = h.registry.blobs_of("aa-1", &digest);
    assert_eq!(h.destroyed("aa").await.status, Status::Destroyed);
    let lines = removed(&pass(&h).await);
    assert!(!h.registry.holds("aa-1", &digest));
    for blob in &blobs {
        assert!(!h.registry.has_blob("aa-1", blob));
    }
    assert!(keys(&h, "aa-1").is_empty(), "{:?}", keys(&h, "aa-1"));
    named_once(&lines, &digest, &attempt);
}

/// Of `lines`, one names the manifest `digest` of `aa-1` (its record's
/// removal) and one the claim of `attempt` that pushed it; no line twice.
fn named_once(lines: &[String], digest: &str, attempt: &str) {
    let reference = reference("aa-1", digest);
    let named: Vec<_> = lines.iter().filter(|l| l.contains(&reference)).collect();
    let asset = format!("removed asset {reference}{}", tail("aa", 1));
    assert_eq!(named, [&asset], "{lines:#?}");
    let claim = format!(" (claim of attempt {attempt}){}", tail("aa", 1));
    let claims = lines.iter().filter(|l| l.ends_with(&claim));
    assert_eq!(claims.count(), 1, "{lines:#?}");
    let once: BTreeSet<_> = lines.iter().collect();
    assert_eq!(once.len(), lines.len(), "{lines:#?}");
}

#[tokio::test]
async fn an_attempt_still_running_at_the_destroy_keeps_its_claim_until_a_pass_sees_it_end() {
    let h = harness();
    *h.builder.remote.lock().unwrap() = true;
    h.create("aa", json!({})).await.unwrap();
    h.crash_at("mid-build", "aa", 1).await;
    let (key, attempt) = claim(&h, "aa-1");
    *h.builder.remote.lock().unwrap() = false;
    assert_eq!(h.destroyed("aa").await.status, Status::Destroyed);
    // running: its claim stays, through any number of passes
    for _ in 0..2 {
        pass(&h).await;
        assert_eq!(keys(&h, "aa-1"), std::slice::from_ref(&key));
    }
    // it ends, tagged; the next pass removes its tag, then its claim
    h.builder.finish(&attempt);
    let tag = format!("sandcastle/test-i/build:{attempt}");
    assert!(tags(&h).contains(&tag));
    let lines = removed(&pass(&h).await);
    assert!(!tags(&h).contains(&tag));
    assert_eq!(keys(&h, "aa-1"), [] as [String; 0]);
    let line = format!(
        "removed {key} (claim of attempt {attempt}; untagged {tag}){}",
        tail("aa", 1)
    );
    assert_eq!(lines, [line]);
}

#[tokio::test]
async fn a_destroy_ending_with_remnants_removes_nothing_and_its_retry_removes_everything() {
    let h = harness();
    let ready = h.ready("aa", json!({})).await;
    let held = held(&h, "aa-1", &ready);
    let before = keys(&h, "aa-1");
    h.docker.load("sidecar", "");
    h.docker
        .run("stray-sidecar", "aa", "test", "sidecar", "x", "sidecar");
    let result = h.destroyed("aa").await;
    assert_eq!(result.status, Status::Failed);
    for _ in 0..3 {
        h.advance(INTERVAL);
        assert_eq!(removed(&pass(&h).await), [] as [String; 0]);
    }
    held.kept(&h);
    assert_eq!(keys(&h, "aa-1"), before);

    h.docker.remove("stray-sidecar");
    assert_eq!(h.destroyed("aa").await.status, Status::Destroyed);
    let lines = removed(&pass(&h).await);
    held.gone(&h);
    expect_lines(&lines, &held);
}

#[tokio::test]
async fn a_removal_stopped_at_any_point_is_finished_by_a_later_pass_once_its_take_over_is_due() {
    for point in [
        "sweep-after-mark",
        "sweep-after-entries",
        "sweep-after-deleting",
        "sweep-after-registry-delete",
        "sweep-after-record-delete",
        "remove-after-claim",
        "remove-after-blob",
    ] {
        let h = harness();
        let held = if point == "remove-after-claim" {
            let (_, digest) = pushed_unheld(&h).await;
            let blobs = h.registry.blobs_of("aa-1", &digest);
            Held {
                inc: "aa-1".into(),
                tags: issued(&h, "aa-1"),
                digest,
                blobs,
            }
        } else {
            let ready = h.ready("aa", json!({})).await;
            held(&h, "aa-1", &ready)
        };
        assert_eq!(h.destroyed("aa").await.status, Status::Destroyed);
        let reached = h.faults.arm(point);
        let (remover, removal) = spawn_pass(&h);
        reached.await.unwrap();
        removal.abort();
        h.executor.kill(&remover);
        if point == "sweep-after-deleting" {
            // the dead remover's deleting is its own until one interval passed
            pass(&h).await;
            let records = h.store.list("sweep/aa-1/assets/").unwrap();
            assert_eq!(records.len(), 1, "{point}");
        }
        h.advance(INTERVAL + 1);
        pass(&h).await;
        held.gone(&h);
        let again = pass(&h).await;
        assert!(again[0].starts_with("nothing to do"), "{point}: {again:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_overlapping_passes_remove_each_thing_once_with_one_line_each() {
    let h = harness();
    let ready = h.ready("aa", json!({})).await;
    let held = held(&h, "aa-1", &ready);
    h.destroyed("aa").await;
    // A pauses at its delete of the bundle; B removes everything; A, let
    // go, finds it done
    let release = h.store.hold_delete(|k| k.starts_with("bundles/aa-1/"));
    let (_, a) = spawn_pass(&h);
    h.store.entered.notified().await;
    let b = removed(&sandcastle_server::reconcile(&h.new_ops()).await);
    release.send(()).unwrap();
    let a = removed(&a.await.unwrap());
    assert!(a.is_empty(), "{a:#?}");
    held.gone(&h);
    expect_lines(&b, &held);
    let once: BTreeSet<_> = b.iter().collect();
    assert_eq!(once.len(), b.len(), "{b:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pass_that_listed_before_the_name_was_created_again_removes_only_the_old_incarnation() {
    let h = harness();
    let first = h.ready("aa", json!({})).await;
    let old = held(&h, "aa-1", &first);
    h.destroyed("aa").await;
    // the pass is held at its last listing of the Store's keys; meanwhile
    // the name is created again and reaches `ready`
    let release = h.store.hold_list(|prefix| prefix == "bundles/");
    let (_, removal) = spawn_pass(&h);
    h.store.entered.notified().await;
    let again = h.ready("aa", json!({})).await;
    let new = held(&h, "aa-3", &again);
    let new_keys = keys(&h, "aa-3");
    release.send(()).unwrap();
    let lines = removed(&removal.await.unwrap());
    assert!(
        lines.iter().all(|l| l.ends_with(&tail("aa", 1))),
        "{lines:#?}"
    );
    old.gone(&h);
    new.kept(&h);
    assert_eq!(keys(&h, "aa-3"), new_keys);
    assert_eq!(block(h.get("aa").await.unwrap()).status, Status::Ready);
    assert!(page(&h, "aa").await.starts_with("<h1>everyone</h1>"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_image_whose_build_output_was_not_kept_still_has_its_tag_removed_with_its_staging() {
    let h = Harness::new();
    // the first build's output never lands: its image is tagged, unindexed
    drop(
        h.store
            .hold(|k, v| k.starts_with("logs/aa/1/") && v.starts_with(b"#1 building")),
    );
    h.create("aa", json!({})).await.unwrap();
    assert_eq!(h.run("aa", 1).await.status, Status::Failed);
    let (key, attempt) = claim(&h, "aa-1");
    let tag = format!("sandcastle/test-i/build:{attempt}");
    assert!(tags(&h).contains(&tag));
    assert_eq!(h.destroyed("aa").await.status, Status::Destroyed);
    let lines = removed(&pass(&h).await);
    assert!(tags(&h).is_empty(), "{:?}", tags(&h));
    assert!(keys(&h, "aa-1").is_empty(), "{:?}", keys(&h, "aa-1"));
    let line = format!(
        "removed {key} (claim of attempt {attempt}; untagged {tag}){}",
        tail("aa", 1)
    );
    assert!(lines.contains(&line), "{lines:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn overlapping_passes_name_an_unheld_assets_manifest_once() {
    let h = harness();
    let (attempt, digest) = pushed_unheld(&h).await;
    let (key, _) = claim(&h, "aa-1");
    assert_eq!(h.destroyed("aa").await.status, Status::Destroyed);
    // A pauses at its delete of the claim, the manifest already deleted;
    // B finishes everything; A, let go, loses the delete
    let release = h.store.hold_delete(move |k| k == key);
    let (_, a) = spawn_pass(&h);
    h.store.entered.notified().await;
    assert!(!h.registry.holds("aa-1", &digest));
    let b = removed(&sandcastle_server::reconcile(&h.new_ops()).await);
    release.send(()).unwrap();
    let mut lines = removed(&a.await.unwrap());
    lines.extend(b);
    assert!(keys(&h, "aa-1").is_empty(), "{:?}", keys(&h, "aa-1"));
    named_once(&lines, &digest, &attempt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn overlapping_passes_name_once_a_manifest_a_claim_pushed_again_over_a_built_asset() {
    let h = harness();
    let first = h.ready("aa", json!({})).await;
    let digest = first.builds["site"].digest.clone();
    let blobs = h.registry.blobs_of("aa-1", &digest);
    // a file the stage does not copy: a new key, the same contents
    let mut tree = h.github.tree(&sha("site-main"));
    tree.insert("README.md".into(), ("not copied\n".into(), false));
    h.github
        .set_commit("demo/site", "extra", &sha("site-extra"), tree);
    let handle = h.create("aa", json!({"site": "extra"})).await.unwrap();
    h.crash_at("mid-push", "aa", handle["seq"].as_u64().unwrap())
        .await;
    let (_, attempt) = claim(&h, "aa-1");
    assert_eq!(h.registry.tagged("aa-1", &attempt).as_ref(), Some(&digest));
    assert_eq!(h.destroyed("aa").await.status, Status::Destroyed);
    // A, the record's remover, pauses at its registry delete; B takes up
    // the claim of the same manifest; A, let go, finishes it
    let release = h.registry.pause(Call::Delete);
    let (_, a) = spawn_pass(&h);
    h.registry.trapped.notified().await;
    let b = removed(&sandcastle_server::reconcile(&h.new_ops()).await);
    release.send(()).unwrap();
    let mut lines = removed(&a.await.unwrap());
    lines.extend(b);
    assert!(!h.registry.holds("aa-1", &digest));
    for blob in &blobs {
        assert!(!h.registry.has_blob("aa-1", blob), "{blob}");
    }
    assert!(keys(&h, "aa-1").is_empty(), "{:?}", keys(&h, "aa-1"));
    named_once(&lines, &digest, &attempt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn overlapping_passes_name_once_an_unindexed_images_tag_untagged_by_the_pass_that_lost() {
    let h = Harness::new();
    // the first build's output never lands: its image is tagged, unindexed
    drop(
        h.store
            .hold(|k, v| k.starts_with("logs/aa/1/") && v.starts_with(b"#1 building")),
    );
    h.create("aa", json!({})).await.unwrap();
    assert_eq!(h.run("aa", 1).await.status, Status::Failed);
    // the discarded write left a permit on `entered`: take it, or the wait
    // for A below returns before A reaches its gate
    h.store.entered.notified().await;
    let (key, attempt) = claim(&h, "aa-1");
    let tag = format!("sandcastle/test-i/build:{attempt}");
    assert_eq!(h.destroyed("aa").await.status, Status::Destroyed);
    // A untags and pauses at its delete of the claim; B finds the tag gone
    // and wins the delete; A, let go, loses it
    let release = h.store.hold_delete(move |k| k == key);
    let (_, a) = spawn_pass(&h);
    h.store.entered.notified().await;
    assert!(!tags(&h).contains(&tag));
    let b = removed(&sandcastle_server::reconcile(&h.new_ops()).await);
    release.send(()).unwrap();
    let mut lines = removed(&a.await.unwrap());
    lines.extend(b);
    assert!(tags(&h).is_empty(), "{:?}", tags(&h));
    assert!(keys(&h, "aa-1").is_empty(), "{:?}", keys(&h, "aa-1"));
    let named: Vec<_> = lines.iter().filter(|l| l.contains(&tag)).collect();
    assert_eq!(named.len(), 1, "{lines:#?}");
    assert!(named[0].ends_with(&tail("aa", 1)), "{lines:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claims_manifest_removed_meanwhile_is_named_once_also_after_a_failed_presence_check() {
    let h = harness();
    let first = h.ready("aa", json!({})).await;
    let digest = first.builds["site"].digest.clone();
    let blobs = h.registry.blobs_of("aa-1", &digest);
    // a file the stage does not copy: a new key, the same contents
    let mut tree = h.github.tree(&sha("site-main"));
    tree.insert("README.md".into(), ("not copied\n".into(), false));
    h.github
        .set_commit("demo/site", "extra", &sha("site-extra"), tree);
    let handle = h.create("aa", json!({"site": "extra"})).await.unwrap();
    h.crash_at("mid-push", "aa", handle["seq"].as_u64().unwrap())
        .await;
    let (_, attempt) = claim(&h, "aa-1");
    assert_eq!(h.destroyed("aa").await.status, Status::Destroyed);
    // A, the record's remover, pauses at its registry delete; B pauses at
    // its handoff of the claim's manifest; A finishes; B's ask of the
    // registry fails; B's next pass settles it
    let release_a = h.registry.pause(Call::Delete);
    let (_, a) = spawn_pass(&h);
    h.registry.trapped.notified().await;
    let record = sweep::asset_key("aa-1", &digest);
    let release_b = h.store.hold(move |k, _| k == record);
    let ops = Arc::new(h.new_ops());
    let b = tokio::spawn({
        let ops = ops.clone();
        async move { sandcastle_server::reconcile(&ops).await }
    });
    h.store.entered.notified().await;
    release_a.send(()).unwrap();
    let mut lines = removed(&a.await.unwrap());
    assert!(!h.registry.holds("aa-1", &digest));
    h.registry.trap(Call::Contains, Trap::Fail);
    release_b.send(()).unwrap();
    lines.extend(removed(&b.await.unwrap()));
    lines.extend(removed(&sandcastle_server::reconcile(&ops).await));
    for blob in &blobs {
        assert!(!h.registry.has_blob("aa-1", blob), "{blob}");
    }
    assert!(keys(&h, "aa-1").is_empty(), "{:?}", keys(&h, "aa-1"));
    named_once(&lines, &digest, &attempt);
}
