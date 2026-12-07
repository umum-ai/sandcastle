//! The sweeper (milestone 9, per incarnation since milestone 12): the last
//! part of every reconciler pass removes what a live staging made and an
//! update moved past (an image Sandcastle issued tags for, with those tags
//! and the `builds/` entries naming its ID, and a bundle) once unreferenced
//! for more than twice `limits.ttl`, each removal one line naming the last
//! holder; a destroyed staging's artifacts go at the next pass, each line
//! naming its incarnation; a reuse that meets a removal either keeps the
//! artifact or makes it anew.

use crate::common;

use std::{collections::BTreeSet, sync::Arc};

use common::{FakeDocker, Harness, INTERVAL, TTL, sha};
use sandcastle_core::{
    bundles,
    staging::{BuildRef, Journal, ResultBlock, Status},
    store::Store,
    sweep::{self, Take},
};
use serde_json::{Value, json};

mod destroyed;
mod races;
mod remover;
mod tags;

const GRACE: u64 = 2 * TTL;

/// One pass of `sandcastle reconcile` on the harness's Ops.
async fn pass(h: &Harness) -> Vec<String> {
    sandcastle_server::reconcile(&h.ops).await
}

/// The removal lines of a pass: the sweeper's and the removal with the
/// staging's.
fn swept(lines: &[String]) -> Vec<String> {
    let sweep = |l: &&String| {
        l.starts_with("swept ") || l.starts_with("untagged image ") || l.starts_with("removed ")
    };
    lines.iter().filter(sweep).cloned().collect()
}

/// A pass that removed nothing says nothing of the sweep.
fn nothing(lines: &[String]) {
    assert!(swept(lines).is_empty(), "{lines:?}");
}

/// This instance's image IDs, the `builds/` entries and the bundles.
fn artifacts(h: &Harness) -> (Vec<String>, Vec<String>, Vec<String>) {
    let images = h.docker.image_ls(&h.instance).into_iter().map(|i| i.id);
    let keys: Vec<_> = h.store.records().into_keys().collect();
    let under = |p: &str| keys.iter().filter(|k| k.starts_with(p)).cloned().collect();
    (images.collect(), under("builds/"), under("bundles/"))
}

fn ids(r: &ResultBlock) -> BTreeSet<String> {
    r.builds.values().map(|b| b.digest.clone()).collect()
}

/// The digest of the bundle stored at `key`.
fn digest(key: &str) -> &str {
    key.rsplit('/').next().unwrap()
}

/// No staging that is not destroyed references a bundle or an image that
/// is gone.
fn consistent(h: &Harness) {
    for (key, record) in h.store.records() {
        if !key.starts_with("journal/") {
            continue;
        }
        let journal: Journal = serde_json::from_slice(&record.value).unwrap();
        if journal.result.status == Status::Destroyed {
            continue;
        }
        let inc = journal.incarnation();
        let pending = journal.pending.iter().map(|p| &p.bundle);
        for digest in journal.bundles.iter().chain(&journal.good).chain(pending) {
            let bundle = h.store.get(&bundles::bundle_key(&inc, digest)).unwrap();
            assert!(
                bundle.is_some(),
                "{key} references the missing bundle {digest}"
            );
            let bundle: Value = serde_json::from_slice(&bundle.unwrap().value).unwrap();
            for id in bundle["inputs"]["images"].as_object().unwrap().values() {
                let id = id.as_str().unwrap();
                assert!(h.docker.holds(id), "{key}'s bundle names the missing {id}");
            }
        }
        for id in ids(&journal.result) {
            assert!(h.docker.holds(&id), "{key} built the missing image {id}");
        }
    }
}

/// Passes every interval until the clock is past `until`, updating `alive`
/// with its refs before it expires; each pass's sweep lines.
async fn passes_until(h: &Harness, until: u64, alive: Option<&str>) -> Vec<String> {
    passes_keeping(h, until, alive.map(|name| (name, json!({})))).await
}

async fn passes_keeping(h: &Harness, until: u64, alive: Option<(&str, Value)>) -> Vec<String> {
    let mut lines = Vec::new();
    let mut created = h.now().as_secs();
    while h.now().as_secs() <= until {
        h.advance(INTERVAL);
        if let Some((name, refs)) = &alive
            && h.now().as_secs() - created >= TTL - INTERVAL
        {
            h.ready(name, refs.clone()).await;
            created = h.now().as_secs();
        }
        lines.extend(swept(&pass(h).await));
    }
    lines
}

/// demo's refs after its update: hello from its `feature` branch.
fn feature() -> Value {
    json!({"hello": "feature"})
}

/// Moves the clock to `until` with no pass, demo updated to [`feature`]
/// again (a run moves the clock a little) so that it does not expire.
async fn kept_until(h: &Harness, until: u64) {
    loop {
        h.ready("demo", feature()).await;
        let now = h.now().as_secs();
        if now >= until {
            return;
        }
        let (rest, most) = (until - now, TTL - INTERVAL);
        if rest <= most {
            h.advance(rest);
            return;
        }
        // the next update leaves at most `most` to go
        h.advance((rest - most).min(most));
    }
}

/// Passes every interval, demo updated to `refs` before it expires, until
/// one removes something: its lines. None removes anything up to twice the
/// TTL after `since`; the first one past it does.
async fn first_removal(h: &Harness, since: u64, refs: &Value) -> Vec<String> {
    let mut created = h.now().as_secs();
    loop {
        h.advance(INTERVAL);
        if h.now().as_secs() - created >= TTL - INTERVAL {
            h.ready("demo", refs.clone()).await;
            created = h.now().as_secs();
        }
        let at = h.now().as_secs();
        let lines = swept(&pass(h).await);
        if at <= since + GRACE {
            assert!(
                lines.is_empty(),
                "at {at}, {}s after {since}: {lines:?}",
                at - since
            );
        } else {
            assert!(at < since + GRACE + 2 * INTERVAL, "{at}: nothing went");
            if !lines.is_empty() {
                return lines;
            }
        }
    }
}

/// A `twin` ref of demo/hello: another build key of hello, with hello's
/// greeting.
fn twin(h: &Harness) {
    let mut tree = h.github.tree(&sha("hello-main"));
    tree.insert("extra.txt".into(), ("twin\n".into(), false));
    h.github
        .set_commit("demo/hello", "twin", &sha("hello-twin"), tree);
}

/// The `builds/` entries that name the image `id`.
fn entries_naming(h: &Harness, id: &str) -> Vec<String> {
    let keys = h.store.list("builds/").unwrap();
    let named = keys.into_iter().filter(|k| {
        let Some(entry) = h.store.get(k).unwrap() else {
            return false;
        };
        serde_json::from_slice::<Value>(&entry.value).unwrap()["digest"] == id
    });
    named.collect()
}

fn entries_of(h: &Harness, id: &str) -> usize {
    entries_naming(h, id).len()
}

/// `demo` ready on main (seq 1), then updated to [`feature`] (seq 2), which
/// ends ready; the next pass finds seq 1's hello, its entry and its bundle
/// unreferenced. Returns seq 1's result block and its bundle's key.
async fn found(h: &Harness) -> (ResultBlock, String) {
    let old = h.ready("demo", json!({})).await;
    let bundle = artifacts(h).2.remove(0);
    let new = h.ready("demo", feature()).await;
    assert_ne!(new.builds["hello"].digest, old.builds["hello"].digest);
    nothing(&pass(h).await);
    (old, bundle)
}

/// The lines of the removal of the image `hello` (its issued tag and its
/// entries, as now) and of the bundle stored at `bundle`, last held by `by`.
fn due(h: &Harness, hello: &str, bundle: &str, by: &str) -> BTreeSet<String> {
    let tags = h.docker.tags_of(hello).join(", ");
    let mut lines = BTreeSet::from([
        format!("swept bundle {}; last held by {by}", digest(bundle)),
        format!("swept image {hello} (untagged {tags}); last held by {by}"),
    ]);
    for entry in entries_naming(h, hello) {
        lines.insert(format!("swept {entry} (image {hello}); last held by {by}"));
    }
    lines
}

fn set(lines: &[String]) -> BTreeSet<String> {
    let set: BTreeSet<_> = lines.iter().cloned().collect();
    assert_eq!(set.len(), lines.len(), "each once: {lines:?}");
    set
}

#[tokio::test]
async fn an_update_leaves_the_old_image_and_bundle_twice_the_ttl_then_each_goes_named_and_the_current_stay()
 {
    let h = Harness::new();
    let (old, bundle) = found(&h).await;
    let found = h.now().as_secs();
    let hello = &old.builds["hello"].digest;
    let lines = due(&h, hello, &bundle, "demo seq 1");
    assert_eq!(lines.len(), 3);
    let entry = entries_naming(&h, hello);
    let before = artifacts(&h);
    assert_eq!((before.0.len(), before.1.len(), before.2.len()), (3, 3, 2));

    // the staging lives on, updated with the same refs before it expires
    let removed = first_removal(&h, found, &feature()).await;
    assert_eq!(set(&removed), lines);
    let now = artifacts(&h);
    let without = |all: &[String], gone: &[String]| -> Vec<String> {
        all.iter().filter(|a| !gone.contains(a)).cloned().collect()
    };
    assert_eq!(now.0, without(&before.0, std::slice::from_ref(hello)));
    assert_eq!(now.1, without(&before.1, &entry));
    assert_eq!(now.2, without(&before.2, std::slice::from_ref(&bundle)));
    assert_eq!((now.1.len(), now.2.len()), (2, 1));
    for id in &now.0 {
        assert_eq!(h.docker.tags_of(id).len(), 1, "{id} keeps its tag");
    }
    // the current ones stay through any number of passes
    let start = h.now().as_secs();
    let later = passes_keeping(&h, start + 2 * GRACE, Some(("demo", feature()))).await;
    assert!(later.is_empty(), "{later:?}");
    assert_eq!(artifacts(&h), now);
    assert!(h.seq("demo").await > 4);
    consistent(&h);
}

#[tokio::test]
async fn a_seq_whose_whole_life_falls_between_two_passes_is_named_last_holder() {
    let h = Harness::new();
    let (old, bundle) = found(&h).await;
    let hello = &old.builds["hello"].digest;
    // seq 3 takes seq 1's hello and bundle again, seq 4 moves past them
    let again = h.ready("demo", json!({})).await;
    assert_eq!(again.builds["hello"].digest, *hello);
    assert!(!again.builds["hello"].built);
    assert_eq!(artifacts(&h).2.len(), 2, "seq 1's bundle, reused");
    h.ready("demo", feature()).await;
    assert_eq!(h.builder.greetings().len(), 3);
    let lines = due(&h, hello, &bundle, "demo seq 3");
    let start = h.now().as_secs();
    let swept = passes_keeping(&h, start + GRACE + INTERVAL, Some(("demo", feature()))).await;
    assert_eq!(set(&swept), lines);
}

#[tokio::test]
async fn a_failed_staging_keeps_what_it_runs_through_any_number_of_passes_until_its_destroy() {
    let h = Harness::new();
    *h.iac.fail.lock().unwrap() = Some("Error: port is already allocated".into());
    h.create("demo", json!({})).await.unwrap();
    let failed = h.run("demo", 1).await;
    assert_eq!(failed.error.unwrap().step, "apply");
    let before = artifacts(&h);
    assert_eq!((before.0.len(), before.1.len(), before.2.len()), (2, 2, 1));

    // it lives on, failed: created again before it expires, failing again
    let start = h.now().as_secs();
    let mut created = start;
    while h.now().as_secs() <= start + 2 * GRACE {
        h.advance(INTERVAL);
        if h.now().as_secs() - created >= TTL - INTERVAL {
            let seq = h.create("demo", json!({})).await.unwrap()["seq"].as_u64();
            assert_eq!(h.run("demo", seq.unwrap()).await.status, Status::Failed);
            created = h.now().as_secs();
        }
        nothing(&pass(&h).await);
        assert_eq!(artifacts(&h), before);
    }
    assert!(h.seq("demo").await > 4);
    consistent(&h);

    // destroyed, it is removed at the next pass
    *h.iac.fail.lock().unwrap() = None;
    h.destroyed("demo").await;
    let lines = swept(&pass(&h).await);
    assert_eq!(lines.len(), 5, "{lines:?}");
    for line in &lines {
        assert!(line.starts_with("removed "), "{line}");
        assert!(
            line.ends_with("; of staging demo created at seq 1"),
            "{line}"
        );
    }
    assert_eq!(artifacts(&h), (vec![], vec![], vec![]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_update_held_before_ready_keeps_what_it_holds_and_its_pending_bundle_through_any_pass() {
    for apply in [false, true] {
        let h = Harness::new();
        twin(&h);
        let (old, bundle) = found(&h).await;
        let lines = due(&h, &old.builds["hello"].digest, &bundle, "demo seq 1");
        let handle = h.create("demo", json!({"hello": "twin"})).await.unwrap();
        let seq = handle["seq"].as_u64().unwrap();
        // held at its apply, its pending bundle written; or held at its
        // bundle's write, its builds held and no bundle naming them
        let (gate, write) = if apply {
            (Some(h.gates.hold("apply", "demo")), None)
        } else {
            let write = h.store.hold(|key, _| key.starts_with("bundles/"));
            (None, Some(write))
        };
        let (_, run) = h.spawn_run("demo", seq);
        if apply {
            h.gates.entered.notified().await;
        } else {
            h.store.entered.notified().await;
        }
        let held = h
            .builder
            .builds
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .digest
            .clone();
        assert!(!ids(&old).contains(&held));

        // converging, it does not expire: only seq 1's go
        let start = h.now().as_secs();
        let swept = passes_until(&h, start + 2 * GRACE, None).await;
        assert_eq!(set(&swept), lines);
        let (images, entries, stored) = artifacts(&h);
        assert!(images.contains(&held) && !h.docker.tags_of(&held).is_empty());
        assert_eq!(entries_of(&h, &held), 1);
        assert_eq!(entries.len(), 3, "twin, feature, web");
        assert_eq!(stored.len(), 1 + usize::from(apply), "seq 2's, the pending");
        if let Some(gate) = gate {
            gate.send(()).unwrap();
        }
        if let Some(write) = write {
            write.send(()).unwrap();
        }
        let ready = run.await.unwrap().unwrap();
        assert_eq!(ready.status, Status::Ready, "{:?}", ready.error);
        assert_eq!(ready.builds["hello"].digest, held);
        consistent(&h);
    }
}

#[tokio::test]
async fn a_hold_taken_and_released_between_two_passes_restarts_the_grace() {
    let h = Harness::new();
    let (old, bundle) = found(&h).await;
    let hello = &old.builds["hello"].digest;
    let found = h.now().as_secs();
    h.advance(2 * INTERVAL);
    h.ready("demo", json!({})).await;
    h.ready("demo", feature()).await;
    h.advance(INTERVAL);
    // found unreferenced again: a full grace from now
    nothing(&pass(&h).await);
    let again = h.now().as_secs();
    kept_until(&h, found + GRACE + 1).await;
    nothing(&pass(&h).await);
    assert!(h.docker.holds(hello));
    kept_until(&h, again + GRACE).await;
    nothing(&pass(&h).await);
    let lines = due(&h, hello, &bundle, "demo seq 3");
    h.advance(1);
    assert_eq!(set(&swept(&pass(&h).await)), lines);
    assert!(!h.docker.holds(hello));
}

#[tokio::test]
async fn sweep_records_outlive_a_restart_and_two_ops_on_one_store_agree() {
    let mut h = Harness::new();
    let (old, bundle) = found(&h).await;
    let lines = due(&h, &old.builds["hello"].digest, &bundle, "demo seq 1");
    let found = h.now().as_secs();
    let second = h.new_ops();
    h.advance(INTERVAL);
    nothing(&sandcastle_server::reconcile(&second).await);
    h.restart();
    kept_until(&h, found + GRACE).await;
    nothing(&pass(&h).await);
    h.advance(1);
    let swept = swept(&sandcastle_server::reconcile(&second).await);
    assert_eq!(set(&swept), lines);
    nothing(&pass(&h).await);
}
