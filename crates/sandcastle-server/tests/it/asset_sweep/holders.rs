//! A holder that meets a removal of its digest: a hit, a build or a
//! recovered attempt pushes again, and the removal loses or finishes first.

use super::*;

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
async fn a_published_build_whose_tag_a_removal_deleted_before_its_lookup_builds_again() {
    let h = harness(STAGED);
    let digest = due(&h).await;
    // a builder that publishes, as Cloud Build's does; another version: a
    // miss of the same files, which it publishes at the digest due
    *h.builder.publishes.lock().unwrap() = Some(h.registry.clone());
    *h.builder.version.lock().unwrap() = "fake-builder 2".into();
    let builds = h.builder.builds.lock().unwrap().len();
    let release = h.gates.hold("published", "aa");
    let seq = back(&h).await;
    let (_, run) = h.spawn_run("aa", seq);
    h.gates.entered.notified().await;
    let sites = |h: &Harness| -> Vec<String> {
        let all = h.builder.builds.lock().unwrap().clone();
        let assets = all[builds..].iter().filter(|b| b.request.target.is_some());
        assets.map(|b| b.request.attempt.clone()).collect()
    };
    let first = sites(&h)[0].clone();
    assert_eq!(h.registry.tagged(INC, &first), Some(digest.clone()));

    // the removal deletes the digest, and with it the attempt's tag
    let lines = pass(&h).await;
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
    assert_eq!(h.registry.tagged(INC, &first), None);
    release.send(()).unwrap();
    let result = run.await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    // the ended build, then one fresh attempt, which published it again
    let attempts = sites(&h);
    assert_eq!(attempts.len(), 2, "{attempts:?}");
    assert_eq!(attempts[0], first);
    assert_eq!(h.registry.tagged(INC, &attempts[1]), Some(digest.clone()));
    assert!(result.builds["site"].built);
    assert_eq!(result.builds["site"].digest, digest);
    assert_eq!(record(&h, &digest).unwrap().holds, holds(&[("aa", seq)]));
    assert_eq!(entries_naming(&h, &digest).len(), 1);
    assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
}
