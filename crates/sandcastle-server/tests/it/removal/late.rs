//! Late local builds: a `buildx` build whose execution died once it had
//! handed on what it made (the image to the daemon's `docker load`, or the
//! asset bundle's manifest put the core sent the registry), still unlanded
//! after its staging was destroyed and removal passes saw nothing tagged,
//! one interval and more apart. The image lands, and goes with the passes
//! after it as an orphan; the manifest put, accepted before the removal
//! unlinked its repository's blobs, is cut by the collection's stop of the
//! registry those freed bytes make due, or, with nothing to collect, lands
//! and is found by the passes after it. No artifact, no `builds/` entry, no
//! tag is left.

use super::*;
use sandcastle_core::providers::Image;

const NO_IMAGE: [Image; 0] = [];

/// [`assets_config`] with `svc` its only service.
fn only(svc: &str) -> String {
    let own = format!("  {svc}:");
    let config = assets_config(FIXED);
    let lines = config.lines();
    let kept = lines.filter(|l| !l.starts_with("  ") || l.starts_with(&own));
    kept.flat_map(|l| [l, "\n"]).collect()
}

/// How many times the registry was stopped.
fn stops(h: &Harness) -> usize {
    h.registry.docker().iter().filter(|l| *l == "stop").count()
}

/// `aa`, building `svc` alone with the local `Buildx`, its execution dead
/// once its build handed what it made on (the image to the daemon's load,
/// or the asset's manifest put to the registry, held at `held`: before its
/// revision, between its revision and its tag, or between its tag's index
/// and current links), which lands later; the
/// staging destroyed, a removal pass while nothing is tagged yet; then the
/// publication lands, and the passes after it.
async fn late(svc: &str, held: Call) {
    let h = Harness::with_buildx("test", &only(svc));
    h.create("aa", json!({})).await.unwrap();
    let image = svc == "hello";
    let (release, issued) = if image {
        (h.gates.hold("load", "aa"), &h.gates.entered)
    } else {
        let (release, wait) = tokio::sync::oneshot::channel();
        *h.registry.trap.lock().unwrap() = Some((held, Trap::Pause(wait)));
        (release, &*h.registry.trapped)
    };
    let (live, run) = h.spawn_run("aa", 1);
    issued.notified().await;
    // the execution dies with its build's publication issued
    run.abort();
    h.executor.kill(&live);
    h.destroy("aa").await.unwrap();
    pass(&h).await;
    assert_eq!(h.run("aa", 2).await.status, Status::Destroyed);
    let (_, attempt) = claim(&h, "aa-1");
    let published = || {
        let tagged = h.registry.tagged("aa-1", &attempt).is_some();
        tagged || !h.docker.image_ls(&h.instance).is_empty()
    };

    pass(&h).await;
    h.advance(INTERVAL + 1);
    pass(&h).await;
    assert!(!published(), "nothing published yet");
    assert_eq!(keys(&h, "aa-1"), [] as [String; 0], "the claim went");
    if !image {
        // a revision cut from its tag goes with the claim: its own
        // collection may stop the registry once more
        assert!(
            stops(&h) >= 1,
            "the freed bytes' collection stopped the registry"
        );
    }

    release.send(()).unwrap();
    let cut = || {
        let log = h.registry.log.lock().unwrap();
        log.iter().any(|l| l.starts_with("cut "))
    };
    while !(if image { published() } else { cut() }) {
        tokio::task::yield_now().await;
    }
    for _ in 0..3 {
        h.advance(INTERVAL + 1);
        pass(&h).await;
    }
    assert!(!published());
    assert_eq!(h.buildx.builds().len(), 1, "built once");
    assert_eq!(h.docker.image_ls(&h.instance), NO_IMAGE);
    let repo = h.registry.repo("aa-1");
    assert!(repo.manifests.is_empty(), "{repo:?}");
    assert!(repo.tags.is_empty(), "{repo:?}");
    assert!(repo.index.is_empty(), "{repo:?}");
    assert!(repo.blobs.is_empty(), "{repo:?}");
    let stored = h.registry.stored.lock().unwrap().clone();
    assert!(stored.is_empty(), "the stored bytes freed: {stored:?}");
    assert_eq!(keys(&h, "aa-1"), [] as [String; 0]);
}

/// A dead execution's claim whose attempt made nothing goes with the pass
/// that finds it so.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_late_local_build_that_never_lands_goes_with_the_pass_that_finds_it() {
    let h = Harness::with_buildx("test", &only("hello"));
    h.create("aa", json!({})).await.unwrap();
    let release = h.gates.hold("build", "aa");
    let (live, run) = h.spawn_run("aa", 1);
    h.gates.entered.notified().await;
    run.abort();
    h.executor.kill(&live);
    drop(release);
    h.destroy("aa").await.unwrap();
    pass(&h).await;
    assert_eq!(h.run("aa", 2).await.status, Status::Destroyed);
    pass(&h).await;
    assert_eq!(keys(&h, "aa-1"), [] as [String; 0]);
    assert_eq!(h.docker.image_ls(&h.instance), NO_IMAGE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_late_local_build_of_an_image_leaves_no_image_tag_or_entry() {
    late("hello", Call::Push).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_late_local_build_of_an_asset_leaves_no_artifact_tag_or_entry() {
    late("site", Call::Push).await;
}

/// The stop cuts the put between its manifest's revision and its tag: the
/// revision, linked untagged, keeps the manifest's bytes from the first
/// collection; the pass that retires the claim deletes it by its recorded
/// digest, and the collection that makes due frees them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_late_local_build_of_an_asset_cut_after_its_revision_leaves_no_manifest() {
    late("site", Call::Tag).await;
}

/// The stop cuts the tag write between its index link and its current
/// link: the tag does not resolve, and a delete by digest does not find it,
/// so its index link would keep the manifest's bytes; the pass that retires
/// the claim deletes the tag by name first, then the revision by digest.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_late_local_build_of_an_asset_cut_inside_its_tag_leaves_no_tag_or_manifest() {
    late("site", Call::Current).await;
}

/// `aa`'s asset push, validated by the registry and not yet written when
/// its execution died, its bytes those `bb` pushed: the removal unlinks
/// `aa`'s blobs, but nothing is free to collect, so the registry is never
/// stopped and the claim waits; the put lands after two passes, and the
/// passes after it remove the manifest, its tag and the claim, `bb`'s
/// asset whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_late_local_build_of_an_accepted_asset_put_leaves_nothing_and_keeps_the_sharer() {
    let h = Harness::with_buildx("test", &only("site"));
    let ready = h.ready("bb", json!({})).await;
    let digest = ready.builds["site"].digest.clone();
    let blobs = h.registry.blobs_of("bb-1", &digest);
    let (release, wait) = tokio::sync::oneshot::channel();
    *h.registry.trap.lock().unwrap() = Some((Call::Push, Trap::Pause(wait)));
    h.create("aa", json!({})).await.unwrap();
    let (live, run) = h.spawn_run("aa", 1);
    h.registry.trapped.notified().await;
    assert_eq!(h.registry.repo("aa-1").blobs, h.registry.repo("bb-1").blobs);
    run.abort();
    h.executor.kill(&live);
    h.destroy("aa").await.unwrap();
    pass(&h).await;
    assert_eq!(h.run("aa", 2).await.status, Status::Destroyed);
    let (_, attempt) = claim(&h, "aa-1");

    pass(&h).await;
    h.advance(INTERVAL + 1);
    pass(&h).await;
    assert_eq!(h.registry.tagged("aa-1", &attempt), None);
    assert!(h.registry.repo("aa-1").blobs.is_empty(), "unlinked");
    assert_eq!(claim(&h, "aa-1").1, attempt, "the claim waits");
    assert!(keys(&h, "aa-1").contains(&"sweep/aa-1/blobs".to_owned()));
    assert_eq!(stops(&h), 0, "nothing to collect");

    release.send(()).unwrap();
    while h.registry.tagged("aa-1", &attempt).is_none() {
        tokio::task::yield_now().await;
    }
    for _ in 0..3 {
        pass(&h).await;
    }
    let repo = h.registry.repo("aa-1");
    assert!(repo.manifests.is_empty(), "{repo:?}");
    assert!(repo.tags.is_empty(), "{repo:?}");
    assert!(repo.blobs.is_empty(), "{repo:?}");
    assert_eq!(keys(&h, "aa-1"), [] as [String; 0]);
    assert_eq!(stops(&h), 0);
    assert!(h.registry.files("bb-1", &digest).is_some());
    assert!(blobs.iter().all(|b| h.registry.has_blob("bb-1", b)));
    assert_eq!(h.buildx.builds().len(), 2);
}
