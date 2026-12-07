//! A reuse, a rebuild or a second pass that meets a removal in progress:
//! the removal loses, or the artifact outlives it or is made anew.

use super::*;

/// [`found`], kept live and past its grace: the next pass removes them.
async fn eligible(h: &Harness) -> (ResultBlock, String) {
    let found = found(h).await;
    kept_until(h, h.now().as_secs() + GRACE + 1).await;
    found
}

fn is_mark(key: &str, value: &[u8]) -> bool {
    let value: Value = serde_json::from_slice(value).unwrap_or_default();
    key.starts_with("sweep/") && value["removing"].is_object()
}

/// A pass of its own Ops, as a task.
fn spawn_pass(h: &Harness) -> tokio::task::JoinHandle<Vec<String>> {
    let ops = h.new_ops();
    tokio::spawn(async move { sandcastle_server::reconcile(&ops).await })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hit_completed_after_the_reference_check_makes_the_removal_lose() {
    let h = Harness::new();
    let (old, _) = eligible(&h).await;
    let hello = old.builds["hello"].digest.clone();
    let key = sweep::image_key("demo-1", &hello);
    let release = h.store.hold(move |k, v| k == key && is_mark(k, v));
    let pass = spawn_pass(&h);
    h.store.entered.notified().await;
    // demo back on main: a hit on seq 1's entry
    let hit = h.ready("demo", json!({})).await;
    assert_eq!(hit.builds["hello"].digest, hello);
    assert!(!hit.builds["hello"].built);
    release.send(()).unwrap();
    let lines = pass.await.unwrap();
    assert!(!lines.iter().any(|l| l.contains(&hello)), "{lines:?}");
    assert!(h.docker.holds(&hello));
    assert_eq!(entries_of(&h, &hello), 1);
    consistent(&h);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_waiter_on_a_claim_completed_after_the_reference_check_makes_the_removal_lose() {
    let h = Harness::new();
    // `twin` is another key of hello whose build gives the same image ID
    twin(&h);
    let id = format!("sha256:{}", "ab".repeat(32));
    let greeting = "hello from main\n".to_owned();
    h.builder.ids.lock().unwrap().insert(greeting, id.clone());
    let (old, _) = eligible(&h).await;
    assert_eq!(old.builds["hello"].digest, id);

    // demo updated to twin: its execution dies mid-build, the attempt runs on
    *h.builder.remote.lock().unwrap() = true;
    let handle = h.create("demo", json!({"hello": "twin"})).await.unwrap();
    let seq = handle["seq"].as_u64().unwrap();
    h.crash_at("mid-build", "demo", seq).await;
    let attempt = h
        .builder
        .builds
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .request
        .attempt
        .clone();

    let key = sweep::image_key("demo-1", &id);
    let release = h.store.hold(move |k, v| k == key && is_mark(k, v));
    // the pass launches the next start, then checks references
    let pass = spawn_pass(&h);
    h.store.entered.notified().await;
    // the next start waits on the claim; the attempt completes, it takes it
    let (_, run) = h.spawn_run("demo", seq);
    h.clock.until_sleeping(1).await;
    h.builder.finish(&attempt);
    // its next poll, a second on, finds the image
    h.advance(1);
    let ready = run.await.unwrap().unwrap();
    assert_eq!(ready.status, Status::Ready, "{:?}", ready.error);
    assert_eq!(ready.builds["hello"].digest, id);
    assert_eq!(
        h.builder.builds.lock().unwrap().len(),
        4,
        "one build of twin"
    );
    release.send(()).unwrap();
    let lines = pass.await.unwrap();
    assert!(lines[0].ends_with("launched start 2"), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains(&id)), "{lines:?}");
    assert!(h.docker.holds(&id));
    consistent(&h);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_apply_finding_its_bundle_after_the_reference_check_makes_the_removal_lose() {
    let h = Harness::new();
    let (_, bundle) = eligible(&h).await;
    let before = artifacts(&h);
    let key = sweep::bundle_key("demo-1", digest(&bundle));
    let release = h.store.hold(move |k, v| k == key && is_mark(k, v));
    let pass = spawn_pass(&h);
    h.store.entered.notified().await;
    // demo back on main: the same bundle as seq 1's
    h.ready("demo", json!({})).await;
    release.send(()).unwrap();
    nothing(&pass.await.unwrap());
    assert_eq!(artifacts(&h), before);
    consistent(&h);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reuser_paused_between_its_hold_and_its_journal_write_keeps_what_it_holds() {
    for bundle in [false, true] {
        let h = Harness::new();
        let (old, old_bundle) = found(&h).await;
        let hello = old.builds["hello"].digest.clone();
        // demo back on main: it reuses seq 1's hello and bundle
        let handle = h.create("demo", json!({})).await.unwrap();
        let seq = handle["seq"].as_u64().unwrap();
        let release = h.store.hold(move |key, value| {
            let value: Value = serde_json::from_slice(value).unwrap_or_default();
            key == "journal/demo"
                && if bundle {
                    value["pending"]["bundle"].is_string()
                } else {
                    value["result"]["builds"]["hello"].is_object()
                }
        });
        let (_, run) = h.spawn_run("demo", seq);
        h.store.entered.notified().await;
        let start = h.now().as_secs();
        let lines = passes_until(&h, start + GRACE + INTERVAL, None).await;
        assert!(h.docker.holds(&hello));
        assert_eq!(entries_of(&h, &hello), 1);
        let (_, _, bundles) = artifacts(&h);
        if bundle {
            assert!(lines.is_empty(), "{lines:?}");
            assert!(bundles.contains(&old_bundle));
        } else {
            // seq 1's bundle, not held yet, went
            let gone = format!(
                "swept bundle {}; last held by demo seq 1",
                digest(&old_bundle)
            );
            assert_eq!(lines, [gone]);
        }
        release.send(()).unwrap();
        let ready = run.await.unwrap().unwrap();
        assert_eq!(ready.status, Status::Ready, "{:?}", ready.error);
        consistent(&h);
    }
}

#[tokio::test]
async fn a_rebuild_of_the_same_id_while_its_removal_is_paused_outlives_the_removal() {
    let h = Harness::new();
    let (old, _) = eligible(&h).await;
    let hello = old.builds["hello"].digest.clone();
    let issued = h.docker.tags_of(&hello);
    let release = h.gates.hold("untag", &issued[0]);
    let pass = spawn_pass(&h);
    h.gates.entered.notified().await;
    // marked removing: demo back on main takes it as absent and builds the
    // same ID again
    let again = h.ready("demo", json!({})).await;
    assert!(again.builds["hello"].built && again.builds["hello"].digest == hello);
    let rebuilt = h.docker.tags_of(&hello);
    assert_eq!(rebuilt.len(), 2);
    release.send(()).unwrap();
    let lines = pass.await.unwrap();
    let kept: Vec<_> = rebuilt.into_iter().filter(|t| *t != issued[0]).collect();
    // what it saw went, the image stays with what the rebuild issued
    let named: Vec<_> = lines.iter().filter(|l| l.contains(&hello)).collect();
    assert_eq!(
        named,
        [&format!(
            "untagged image {hello} ({}); it stays, still tagged {}; last held by demo seq 1",
            issued[0], kept[0]
        )]
    );
    assert_eq!(h.docker.tags_of(&hello), kept);
    assert_eq!(entries_of(&h, &hello), 1);
    consistent(&h);
}

/// demo built one image ID under two keys of hello (main at seq 1, `twin`
/// at seq 2), then moved past both (seq 3): both entries are due.
async fn one_id_two_keys(h: &Harness, id: &str) {
    twin(h);
    let greeting = "hello from main\n".to_owned();
    h.builder
        .ids
        .lock()
        .unwrap()
        .insert(greeting, id.to_owned());
    h.ready("demo", json!({})).await;
    let tw = h.ready("demo", json!({"hello": "twin"})).await;
    assert!(tw.builds["hello"].built && tw.builds["hello"].digest == id);
    h.ready("demo", feature()).await;
    nothing(&pass(h).await);
    kept_until(h, h.now().as_secs() + GRACE + 1).await;
    assert_eq!(h.docker.tags_of(id).len(), 2, "one tag per key's build");
    assert_eq!(entries_of(h, id), 2);
}

#[tokio::test]
async fn a_hit_on_a_second_key_of_one_id_interleaved_with_its_sweep_builds_it_anew() {
    let h = Harness::new();
    let id = format!("sha256:{}", "cd".repeat(32));
    one_id_two_keys(&h, &id).await;
    let issued = h.docker.tags_of(&id);

    let release = h.gates.hold("untag", &issued[0]);
    let pass = spawn_pass(&h);
    h.gates.entered.notified().await;
    let again = h.ready("demo", json!({"hello": "twin"})).await;
    assert!(again.builds["hello"].built && again.builds["hello"].digest == id);
    release.send(()).unwrap();
    pass.await.unwrap();
    let tags = h.docker.tags_of(&id);
    assert_eq!(tags.len(), 1);
    assert!(!issued.contains(&tags[0]));
    // the first key's entry went; the second names the image built anew
    assert_eq!(entries_of(&h, &id), 1);
    consistent(&h);
}

#[tokio::test]
async fn overlapping_passes_remove_each_artifact_once_and_neither_fails() {
    let h = Harness::new();
    let (old, bundle) = eligible(&h).await;
    let hello = &old.builds["hello"].digest;
    let lines = due(&h, hello, &bundle, "demo seq 1");
    let issued = h.docker.tags_of(hello);
    let release = h.gates.hold("untag", &issued[0]);
    let first = spawn_pass(&h);
    h.gates.entered.notified().await;
    let second = sandcastle_server::reconcile(&h.new_ops()).await;
    release.send(()).unwrap();
    let first = first.await.unwrap();
    let mut all = swept(&first);
    all.extend(swept(&second));
    assert_eq!(set(&all), lines);
    assert!(!h.docker.holds(hello));
    let (images, entries, bundles) = artifacts(&h);
    assert_eq!((images.len(), entries.len(), bundles.len()), (2, 2, 1));
    consistent(&h);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bundle_written_anew_outlives_every_pass_on_the_removal_it_met() {
    for early in [false, true] {
        let h = Harness::new();
        let (_, bundle) = eligible(&h).await;
        let gate = bundle.clone();
        let first = h.store.hold_delete(move |k| k == gate);
        let a = spawn_pass(&h);
        h.store.entered.notified().await;
        // demo back on main: it meets the mark, holds the bundle as made and
        // writes it anew
        let handle = h.create("demo", json!({})).await.unwrap();
        let seq = handle["seq"].as_u64().unwrap();
        let gate = bundle.clone();
        let write = h.store.hold(move |k, _| k == gate);
        let (_, run) = h.spawn_run("demo", seq);
        h.store.entered.notified().await;
        // a second pass resumes the removal, before or after the write
        let (b, ready) = if early {
            write.send(()).unwrap();
            let ready = run.await.unwrap().unwrap();
            (sandcastle_server::reconcile(&h.new_ops()).await, ready)
        } else {
            let b = sandcastle_server::reconcile(&h.new_ops()).await;
            write.send(()).unwrap();
            (b, run.await.unwrap().unwrap())
        };
        first.send(()).unwrap();
        let mut lines = swept(&a.await.unwrap());
        lines.extend(swept(&b));
        assert_eq!(ready.status, Status::Ready, "{:?}", ready.error);
        assert!(h.store.get(&bundle).unwrap().is_some());
        let gone = lines.iter().filter(|l| l.starts_with("swept bundle "));
        assert_eq!(gone.count(), usize::from(!early), "{lines:?}");
        consistent(&h);
    }
}

/// The hit's entry is gone, also when another staging has built the same
/// ID again (in its own incarnation) before the hold lands.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hit_whose_hold_lands_after_the_whole_removal_builds_the_image_anew() {
    for other in [false, true] {
        hit_after_the_removal(other).await;
    }
}

async fn hit_after_the_removal(other: bool) {
    let h = Harness::new();
    let (old, _) = eligible(&h).await;
    let hello = old.builds["hello"].digest.clone();
    let key = sweep::image_key("demo-1", &hello);
    let release = h.store.hold(move |k, v| {
        let v: Value = serde_json::from_slice(v).unwrap_or_default();
        k == key && v["holds"]["demo"].is_u64()
    });
    // demo back on main: its hit's hold is held
    let handle = h.create("demo", json!({})).await.unwrap();
    let seq = handle["seq"].as_u64().unwrap();
    let (_, run) = h.spawn_run("demo", seq);
    h.store.entered.notified().await;
    let lines = swept(&pass(&h).await);
    let named = format!("swept image {hello} ");
    assert!(lines.iter().any(|l| l.starts_with(&named)), "{lines:?}");
    assert!(!h.docker.holds(&hello));
    if other {
        let cc = h.ready("cc", json!({})).await;
        assert!(cc.builds["hello"].built && cc.builds["hello"].digest == hello);
    }
    release.send(()).unwrap();
    let again = run.await.unwrap().unwrap();
    assert_eq!(again.status, Status::Ready, "{:?}", again.error);
    assert!(again.builds["hello"].built && again.builds["hello"].digest == hello);
    assert_eq!(
        entries_of(&h, &hello),
        1 + usize::from(other),
        "one per incarnation"
    );
    consistent(&h);
}

/// A pass paused in a removal that another pass finished acts on nothing
/// of a later removal of the same image ID: one Docker refused stays marked
/// for a later pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paused_pass_leaves_a_later_removal_of_the_same_id_to_a_later_pass() {
    let h = Harness::new();
    let (old, _) = eligible(&h).await;
    let hello = old.builds["hello"].digest.clone();
    let entry = entries_naming(&h, &hello).remove(0);
    let gate = entry.clone();
    let paused = h.store.hold_delete(move |k| k == gate);
    let held = spawn_pass(&h);
    h.store.entered.notified().await;
    let during = swept(&pass(&h).await);
    assert!(during.iter().any(|l| l.contains(&entry)), "{during:?}");
    assert!(!h.docker.holds(&hello));

    // built again (the same ID, a new tag), moved past again and past a new
    // grace; Docker refuses the new tag
    let again = h.ready("demo", json!({})).await;
    assert_eq!(again.builds["hello"].digest, hello);
    let tag = h.docker.tags_of(&hello).remove(0);
    h.ready("demo", feature()).await;
    nothing(&pass(&h).await);
    kept_until(&h, h.now().as_secs() + GRACE + 1).await;
    h.docker.refused.lock().unwrap().insert(tag.clone());
    let refused = swept(&pass(&h).await);
    assert!(!refused.iter().any(|l| l.contains(&hello)), "{refused:?}");

    paused.send(()).unwrap();
    let after = swept(&held.await.unwrap());
    assert!(!after.iter().any(|l| l.contains(&tag)), "{after:?}");
    let key = sweep::image_key("demo-1", &hello);
    let record = h.store.get(&key).unwrap().expect("the later removal's");
    assert!(is_mark(&key, &record.value));
    assert_eq!(h.docker.tags_of(&hello), std::slice::from_ref(&tag));

    h.docker.refused.lock().unwrap().clear();
    let last = swept(&pass(&h).await);
    let named = format!(
        "swept image {hello} (untagged {tag}); last held by demo seq {}",
        again.seq
    );
    assert!(last.contains(&named), "{last:?}");
    assert!(last.iter().any(|l| l.contains(&entry)), "{last:?}");
    assert!(!h.docker.holds(&hello));
    assert_eq!(entries_of(&h, &hello), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rebuild_of_one_key_and_a_hit_on_another_of_one_id_outlive_its_paused_removal() {
    let h = Harness::new();
    let id = format!("sha256:{}", "ef".repeat(32));
    one_id_two_keys(&h, &id).await;
    let issued = h.docker.tags_of(&id);
    let release = h.gates.hold("untag", &issued[0]);
    let pass = spawn_pass(&h);
    h.gates.entered.notified().await;
    // demo needs the first key, then the second, while the removal is paused
    let main = h.ready("demo", json!({})).await;
    let tw = h.ready("demo", json!({"hello": "twin"})).await;
    release.send(()).unwrap();
    pass.await.unwrap();
    for r in [&main, &tw] {
        assert_eq!(r.status, Status::Ready, "{:?}", r.error);
        assert_eq!(r.builds["hello"].digest, id);
    }
    assert!(h.docker.holds(&id));
    assert!(h.docker.tags_of(&id).iter().all(|t| !issued.contains(t)));
    assert_eq!(entries_of(&h, &id), 2, "each live key keeps its entry");
    // and they live on past a grace
    let start = h.now().as_secs();
    let twin = json!({"hello": "twin"});
    let lines = passes_keeping(&h, start + GRACE + INTERVAL, Some(("demo", twin))).await;
    assert!(!lines.iter().any(|l| l.contains(&id)), "{lines:?}");
    assert_eq!(entries_of(&h, &id), 2);
    consistent(&h);
}
