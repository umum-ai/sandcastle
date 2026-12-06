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

/// Every Store record of the incarnation `inc`.
fn records_of(h: &Harness, inc: &str) -> Vec<String> {
    let of = |k: &String| k.split('/').nth(1) == Some(inc);
    h.store.records().into_keys().filter(of).collect()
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

/// [`found`], kept live and past its grace: the next pass removes them.
async fn eligible(h: &Harness) -> (ResultBlock, String) {
    let found = found(h).await;
    kept_until(h, h.now().as_secs() + GRACE + 1).await;
    found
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
async fn a_destroyed_or_expired_staging_s_artifacts_go_at_the_next_pass_each_named_with_its_incarnation()
 {
    for expire in [false, true] {
        let h = Harness::new();
        let ready = h.ready("demo", json!({})).await;
        let before = artifacts(&h);
        assert_eq!(before.0, ids(&ready).into_iter().collect::<Vec<_>>());
        assert_eq!((before.1.len(), before.2.len()), (2, 1));
        let tail = "; of staging demo created at seq 1";
        let mut lines = BTreeSet::from([format!("removed bundle {}{tail}", digest(&before.2[0]))]);
        for id in &before.0 {
            let tag = h.docker.tags_of(id).join(", ");
            lines.insert(format!("removed image {id} (untagged {tag}){tail}"));
            for entry in entries_naming(&h, id) {
                lines.insert(format!("removed {entry} (image {id}){tail}"));
            }
        }
        if expire {
            h.advance(TTL);
            let lines = pass(&h).await;
            assert!(lines[0].contains("expired"), "{lines:?}");
            nothing(&lines);
            assert_eq!(h.run("demo", 2).await.status, Status::Destroyed);
        } else {
            h.destroyed("demo").await;
        }
        assert_eq!(artifacts(&h), before);

        assert_eq!(set(&swept(&pass(&h).await)), lines);
        assert_eq!(artifacts(&h), (vec![], vec![], vec![]));
        assert!(!h.store.records().keys().any(|k| k.starts_with("sweep/")));
        assert_eq!(h.images.untagged.lock().unwrap().len(), 2);
        // the removal's lines count as something done; then there is nothing
        let lines = pass(&h).await;
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("nothing to do"), "{lines:?}");

        // Created again: built again, and ready.
        h.ready("demo", json!({})).await;
        assert_eq!(h.builder.greetings().len(), 4);
        consistent(&h);
    }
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
async fn stagings_with_equal_inputs_each_build_and_a_destroy_removes_only_its_own() {
    let h = Harness::new();
    let demo = h.ready("demo", json!({})).await;
    let other = h.ready("other", json!({})).await;
    assert_eq!(h.builder.greetings().len(), 4, "one build each, not shared");
    for svc in ["hello", "web"] {
        assert!(other.builds[svc].built);
        assert_eq!(other.builds[svc].digest, demo.builds[svc].digest);
        assert_eq!(h.docker.tags_of(&other.builds[svc].digest).len(), 2);
    }
    let theirs = records_of(&h, "other-1");
    h.destroyed("demo").await;

    // demo's go at the next pass; an image ID both built stays with other's tag
    let lines = swept(&pass(&h).await);
    assert_eq!(lines.len(), 5, "{lines:?}");
    for line in &lines {
        assert!(
            line.ends_with("; of staging demo created at seq 1"),
            "{line}"
        );
    }
    let stays = lines
        .iter()
        .filter(|l| l.contains("it stays, still tagged"));
    assert_eq!(stays.count(), 2, "{lines:?}");
    assert_eq!(records_of(&h, "demo-1"), [] as [String; 0]);
    assert_eq!(records_of(&h, "other-1"), theirs);

    // other lives on: updated with the same refs before it expires
    let start = h.now().as_secs();
    let lines = passes_until(&h, start + GRACE + 3 * INTERVAL, Some("other")).await;
    assert!(lines.is_empty(), "{lines:?}");
    let now = artifacts(&h);
    assert_eq!(now.0, ids(&other).into_iter().collect::<Vec<_>>());
    for id in &now.0 {
        assert_eq!(h.docker.tags_of(id).len(), 1, "{id} keeps other's tag");
    }
    assert_eq!((now.1.len(), now.2.len()), (2, 1));
    assert!(h.seq("other").await > 2);
    consistent(&h);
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
async fn an_image_tagged_by_hand_keeps_that_tag_and_stays_and_others_images_are_never_touched() {
    let docker = Arc::new(FakeDocker::default());
    let h = Harness::with("test", docker.clone());
    let other = Harness::with("other", docker.clone());
    let theirs = ids(&other.ready("demo", json!({})).await);
    let ready = h.ready("demo", json!({})).await;
    let bundle = artifacts(&h).2.remove(0);
    let (hello, web) = (&ready.builds["hello"].digest, &ready.builds["web"].digest);
    let issued = docker.tags_of(hello);
    let web_tag = docker.tags_of(web);
    let entries: Vec<_> = [hello, web]
        .into_iter()
        .flat_map(|id| entries_naming(&h, id).into_iter().map(move |e| (e, id)))
        .collect();
    docker.tag(hello, "mine:keep");
    // labelled with this instance, with no tag Sandcastle issued on record
    docker.build("sha256:stray", "", "stray:1", "test");
    docker.build("sha256:held", "", "held:1", "test");
    let demo = BuildRef {
        name: "demo".into(),
        seq: 1,
    };
    let held = sweep::image_key("demo-1", "sha256:held");
    sweep::hold(&*h.store, &held, "sha256:held", &demo, Take::Made(None)).unwrap();
    let records = other.store.records();

    // updated to other builds of both: seq 1's are unreferenced
    let both = json!({"hello": "feature", "web": "feature"});
    h.ready("demo", both.clone()).await;
    nothing(&pass(&h).await);
    let start = h.now().as_secs();
    let lines = passes_keeping(&h, start + GRACE, Some(("demo", both.clone()))).await;
    let tail = "; last held by demo seq 1";
    let mut want = BTreeSet::from([
        format!("swept bundle {}{tail}", digest(&bundle)),
        format!(
            "untagged image {hello} ({}); it stays, still tagged mine:keep{tail}",
            issued[0]
        ),
        format!("swept image {web} (untagged {}){tail}", web_tag[0]),
    ]);
    for (entry, id) in entries {
        want.insert(format!("swept {entry} (image {id}){tail}"));
    }
    assert_eq!(set(&lines), want);
    assert_eq!(docker.tags_of(hello), ["mine:keep"]);
    assert!(!docker.holds(web));
    for id in ["sha256:stray", "sha256:held"]
        .into_iter()
        .chain(theirs.iter().map(String::as_str))
    {
        assert!(docker.holds(id) && !docker.tags_of(id).is_empty(), "{id}");
    }
    assert_eq!(other.store.records(), records);
    assert_eq!(entries_of(&h, hello) + entries_of(&h, web), 0);
    // later passes say nothing more of it
    let start = h.now().as_secs();
    let lines = passes_keeping(&h, start + GRACE + 1, Some(("demo", both))).await;
    assert!(lines.is_empty(), "{lines:?}");

    // its entries went: a later need is a miss, built again
    h.ready("demo", json!({})).await;
    assert_eq!(h.builder.greetings().len(), 6);
    assert_eq!(docker.tags_of(hello).len(), 2);
    consistent(&h);
}

#[tokio::test]
async fn a_recreated_name_builds_afresh_and_the_old_incarnation_s_removal_leaves_the_new_one_s() {
    let h = Harness::new();
    let old = h.ready("demo", json!({})).await;
    let old_tags: Vec<_> = ids(&old).iter().map(|id| h.docker.tags_of(id)).collect();
    h.destroyed("demo").await;
    // created again before any pass: a new incarnation, which builds afresh
    let new = h.ready("demo", json!({})).await;
    assert_eq!(new.seq, 3);
    assert_eq!(h.builder.greetings().len(), 4, "built again");
    for svc in ["hello", "web"] {
        assert!(new.builds[svc].built);
        assert_eq!(new.builds[svc].digest, old.builds[svc].digest);
    }
    assert_eq!(artifacts(&h).2.len(), 2, "a bundle of each incarnation");
    let fresh = records_of(&h, "demo-3");
    let snapshot = |h: &Harness| {
        let records = h.store.records();
        fresh
            .iter()
            .map(|k| records.get(k).cloned())
            .collect::<Vec<_>>()
    };
    let kept = snapshot(&h);

    let lines = swept(&pass(&h).await);
    assert_eq!(lines.len(), 5, "{lines:?}");
    for line in &lines {
        assert!(
            line.ends_with("; of staging demo created at seq 1"),
            "{line}"
        );
    }
    assert_eq!(records_of(&h, "demo-1"), [] as [String; 0]);
    assert_eq!(snapshot(&h), kept);
    for (id, old) in ids(&new).iter().zip(&old_tags) {
        let tags = h.docker.tags_of(id);
        assert_eq!(tags.len(), 1, "{id}");
        assert!(!old.contains(&tags[0]), "{id} keeps the new tag");
    }

    // the new incarnation lives on, updated before it expires
    let start = h.now().as_secs();
    let lines = passes_until(&h, start + GRACE + 3 * INTERVAL, Some("demo")).await;
    assert!(lines.is_empty(), "{lines:?}");
    let now = artifacts(&h);
    assert_eq!(now.0, ids(&new).into_iter().collect::<Vec<_>>());
    assert_eq!((now.1.len(), now.2.len()), (2, 1));
    assert!(now.2[0].starts_with("bundles/demo-3/"));
    consistent(&h);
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

#[tokio::test]
async fn an_issued_tag_moved_to_another_instances_image_is_never_removed() {
    let docker = Arc::new(FakeDocker::default());
    let h = Harness::with("test", docker.clone());
    let ready = h.ready("demo", json!({})).await;
    let hello = ready.builds["hello"].digest.clone();
    let issued = docker.tags_of(&hello);
    docker.tag(&hello, "mine:keep");
    docker.build("sha256:foreign", "", "foreign:1", "other");
    docker.tag("sha256:foreign", &issued[0]);
    h.ready("demo", feature()).await;
    nothing(&pass(&h).await);
    kept_until(&h, h.now().as_secs() + GRACE + 1).await;
    let lines = swept(&pass(&h).await);
    // hello carries no tag Sandcastle issued any more: no candidate
    assert!(!lines.iter().any(|l| l.contains(&hello)), "{lines:?}");
    let foreign: BTreeSet<_> = docker.tags_of("sha256:foreign").into_iter().collect();
    assert_eq!(
        foreign,
        BTreeSet::from(["foreign:1".into(), issued[0].clone()])
    );
    assert_eq!(docker.tags_of(&hello), ["mine:keep"]);
    assert!(!h.images.untagged.lock().unwrap().contains(&issued[0]));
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
