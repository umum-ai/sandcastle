//! Removed with its staging: a destroyed staging's asset goes at the next
//! pass, and the name created again builds and pushes it anew.

use super::*;

/// `aa` ready, destroyed, and one pass: its asset, its blobs (layer and
/// config) and the pass's lines of removals.
async fn removed(h: &Harness) -> (ImageBuild, [String; 2], Vec<String>) {
    let ready = h.ready("aa", json!({})).await;
    let site = ready.builds["site"].clone();
    let held = record(h, "aa-1", &site.digest).unwrap().holds;
    assert_eq!(held, holds(&[("aa", 1)]));
    let blobs = h.registry.blobs_of("aa-1", &site.digest);
    h.destroyed("aa").await;
    let lines = pass(h).await;
    let removals = lines.into_iter().filter(|l| l.starts_with("removed "));
    (site, blobs, removals.collect())
}

#[tokio::test]
async fn a_destroyed_stagings_asset_goes_at_the_next_pass_with_its_blobs_entries_and_record() {
    let h = harness(STAGED);
    let (site, blobs, lines) = removed(&h).await;
    let (digest, at) = (&site.digest, reference(&h, "aa-1", &site.digest));
    let of = "of staging aa created at seq 1";
    let named: Vec<_> = lines.iter().filter(|l| l.contains(digest)).collect();
    assert_eq!(named, [&format!("removed asset {at}; {of}")]);
    // its manifest, then its blobs, in its own repository
    assert_eq!(h.registry.deletes(), [format!("deleted {at}")]);
    assert!(!h.registry.holds("aa-1", digest));
    for blob in &blobs {
        assert!(!h.registry.has_blob("aa-1", blob), "{blob}");
        let line = format!("removed blob {}; {of}", reference(&h, "aa-1", blob));
        assert!(lines.contains(&line), "{lines:?}");
    }
    assert_eq!(h.registry.blob_deletes().len(), 2);
    assert!(h.registry.repo("aa-1").tags.is_empty());
    assert_eq!(keys_of(&h, digest), [] as [String; 0]);
    assert!(record(&h, "aa-1", digest).is_none());
    assert!(sweep::read_blobs(&*h.store, "aa-1").unwrap().is_none());
    let again = pass(&h).await;
    assert!(again[0].starts_with("nothing to do"), "{again:?}");
}

#[tokio::test]
async fn recreated_a_staging_builds_and_pushes_its_asset_again_and_serves_it() {
    let h = harness(STAGED);
    let (site, _, _) = removed(&h).await;
    let again = h.ready("aa", json!({})).await;
    let rebuilt = &again.builds["site"];
    // the same files: the same digest, in the new incarnation's repository
    let inc = format!("aa-{}", again.seq);
    let at = reference(&h, &inc, &site.digest);
    assert_eq!(
        (&rebuilt.digest, rebuilt.built, rebuilt.reference.as_deref()),
        (&site.digest, true, Some(at.as_str()))
    );
    let pushed = of_kind(&h, "aa", again.seq, "asset_pushed").await;
    assert_eq!(pushed.len(), 1);
    assert_eq!(pushed[0]["reference"], at.as_str());
    let pulled = of_kind(&h, "aa", again.seq, "asset_pulled").await;
    assert_eq!(pulled.len(), 1);
    assert_eq!(pulled[0]["reference"], at.as_str());
    assert!(h.registry.holds(&inc, &site.digest));
    assert!(!h.registry.holds("aa-1", &site.digest));
    assert_eq!(asset_builds(&h).len(), 2);
    assert!(
        page(&h, "aa")
            .await
            .starts_with("<h1>aa</h1> site from main\n")
    );
}
