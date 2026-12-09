//! Late local builds: a `buildx` build whose execution died once it had
//! handed on what it made (the image to the daemon's `docker load`, or the
//! asset bundle's manifest put the core sent the registry), which lands
//! after its staging was destroyed and a removal pass saw nothing tagged.
//! The image, or the asset bundle, goes with the passes after it lands: no
//! artifact, no `builds/` entry, no tag is left.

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

/// `aa`, building `svc` alone with the local `Buildx`, its execution dead
/// once its build handed what it made on (the image to the daemon's load,
/// or the asset's manifest put to the registry), which lands later; the
/// staging destroyed, a removal pass while nothing is tagged yet; then the
/// publication lands, and the passes after it.
async fn late(svc: &str) {
    let h = Harness::with_buildx("test", &only(svc));
    h.create("aa", json!({})).await.unwrap();
    let image = svc == "hello";
    let (release, issued) = if image {
        (h.gates.hold("load", "aa"), &h.gates.entered)
    } else {
        let (release, wait) = tokio::sync::oneshot::channel();
        *h.registry.trap.lock().unwrap() = Some((Call::Push, Trap::Pause(wait)));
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
    assert!(!published(), "nothing published yet");
    assert_ne!(keys(&h, "aa-1"), [] as [String; 0], "the claim waits");

    release.send(()).unwrap();
    while !published() {
        tokio::task::yield_now().await;
    }
    for _ in 0..3 {
        h.advance(INTERVAL + 1);
        pass(&h).await;
    }
    assert_eq!(h.buildx.builds().len(), 1, "built once");
    assert_eq!(h.docker.image_ls(&h.instance), NO_IMAGE);
    let repo = h.registry.repo("aa-1");
    assert!(repo.manifests.is_empty(), "{repo:?}");
    assert!(repo.tags.is_empty(), "{repo:?}");
    assert!(repo.blobs.is_empty(), "{repo:?}");
    assert_eq!(keys(&h, "aa-1"), [] as [String; 0]);
}

/// A dead execution's claim whose attempt made nothing goes one interval
/// after the pass that saw it so.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_late_local_build_that_never_lands_goes_after_an_interval() {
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
    claim(&h, "aa-1");
    pass(&h).await;
    h.advance(INTERVAL);
    pass(&h).await;
    assert_ne!(keys(&h, "aa-1"), [] as [String; 0], "the claim waits");
    h.advance(1);
    pass(&h).await;
    assert_eq!(keys(&h, "aa-1"), [] as [String; 0]);
    assert_eq!(h.docker.image_ls(&h.instance), NO_IMAGE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_late_local_build_of_an_image_leaves_no_image_tag_or_entry() {
    late("hello").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_late_local_build_of_an_asset_leaves_no_artifact_tag_or_entry() {
    late("site").await;
}
