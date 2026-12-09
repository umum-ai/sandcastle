//! Late local builds: a `buildx` build whose staging was destroyed while it
//! ran, its execution alive and building (found dead by a pass, which
//! started the destroy; it answers again), ends after a removal pass saw
//! its attempt unfinished. The image it tags, or the asset bundle it
//! exports and the core pushes, goes with the passes after its end: no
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

/// `aa`, building `svc` alone with the local `Buildx`, destroyed while its
/// execution, alive, is held mid-build; a removal pass while the build is
/// unfinished; then its end, and the passes after it.
async fn late(svc: &str) {
    let h = Harness::with_buildx("test", &only(svc));
    h.create("aa", json!({})).await.unwrap();
    let release = h.gates.hold("build", "aa");
    let (live, run) = h.spawn_run("aa", 1);
    h.gates.entered.notified().await;
    h.destroy("aa").await.unwrap();
    // found dead by a pass, which starts the destroy, it lives on, building
    h.executor.kill(&live);
    pass(&h).await;
    h.executor.alive.lock().unwrap().insert(live.clone());
    assert_eq!(h.run("aa", 2).await.status, Status::Destroyed);
    let (_, attempt) = claim(&h, "aa-1");
    assert!(h.executor.lives(&live));

    pass(&h).await;
    assert_eq!(h.docker.image_ls(&h.instance), NO_IMAGE);
    assert_eq!(h.registry.tagged("aa-1", &attempt), None);

    release.send(()).unwrap();
    // it lost its lease to the destroy: it ends without a result of its own
    assert!(h.driven(run).await.unwrap().is_err());
    let image = !h.docker.image_ls(&h.instance).is_empty();
    assert!(
        image || h.registry.tagged("aa-1", &attempt).is_some(),
        "nothing made"
    );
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_late_local_build_of_an_image_leaves_no_image_tag_or_entry() {
    late("hello").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_late_local_build_of_an_asset_leaves_no_artifact_tag_or_entry() {
    late("site").await;
}
