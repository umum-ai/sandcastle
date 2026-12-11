//! Overlapping passes: each thing is removed and named once, and a pass
//! that listed before the name was created again removes only the old one.

use super::*;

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
    let dead = h.executor.last("aa");
    h.converge_as(&dead).run("aa", 1).await.unwrap_err();
    h.executor.kill(&dead);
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
    let asked = h.registry.checks.count();
    release_b.send(()).unwrap();
    lines.extend(removed(&b.await.unwrap()));
    // a pass asks once, and leaves the fault to the next
    assert_eq!(h.registry.checks.count(), asked + 1);
    lines.extend(removed(&sandcastle_server::reconcile(&ops).await));
    assert_eq!(h.registry.checks.count(), asked + 2);
    for blob in &blobs {
        assert!(!h.registry.has_blob("aa-1", blob), "{blob}");
    }
    assert!(keys(&h, "aa-1").is_empty(), "{:?}", keys(&h, "aa-1"));
    named_once(&lines, &digest, &attempt);
}
