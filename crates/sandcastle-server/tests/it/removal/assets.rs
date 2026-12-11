//! Assets with their staging: a layer an update replaced, a push
//! interrupted or not yet held, each removed at the destroy.

use super::*;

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
