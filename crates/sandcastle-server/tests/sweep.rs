//! The sweeper (milestone 9): the last part of every reconciler pass removes
//! an image Sandcastle issued tags for (those tags, the `builds/` entries
//! naming its ID) and a bundle once unreferenced for more than twice
//! `limits.ttl`, each removal one line naming the last holder; a reuse that
//! meets a removal either keeps the artifact or makes it anew.

mod common;

use std::{collections::BTreeSet, sync::Arc};

use common::{FakeDocker, Harness, INTERVAL, TTL, sha};
use sandcastle_core::{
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

fn swept(lines: &[String]) -> Vec<String> {
    let sweep = |l: &&String| l.starts_with("swept ") || l.starts_with("untagged image ");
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
        let pending = journal.pending.iter().map(|p| &p.bundle);
        for digest in journal.bundles.iter().chain(&journal.good).chain(pending) {
            let bundle = h.store.get(&format!("bundles/{digest}")).unwrap();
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

/// Passes every interval until the clock is past `until`, re-creating
/// `alive` with its refs before it expires; each pass's sweep lines.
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

/// A `twin` ref of demo/hello: another build key of hello.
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

/// `demo` ready, then destroyed; the next pass finds its artifacts
/// unreferenced. Returns its result block.
async fn destroyed_and_found(h: &Harness) -> ResultBlock {
    let ready = h.ready("demo", json!({})).await;
    h.destroyed("demo").await;
    nothing(&pass(h).await);
    ready
}

#[tokio::test]
async fn destroyed_or_expired_artifacts_stay_through_their_grace_and_go_in_one_named_pass() {
    for expire in [false, true] {
        let h = Harness::new();
        let ready = h.ready("demo", json!({})).await;
        if expire {
            h.advance(TTL);
            let lines = pass(&h).await;
            assert!(lines[0].contains("expired"), "{lines:?}");
            assert_eq!(h.run("demo", 2).await.status, Status::Destroyed);
        } else {
            h.destroyed("demo").await;
        }
        let before = artifacts(&h);
        assert_eq!(before.0, ids(&ready).into_iter().collect::<Vec<_>>());
        assert_eq!((before.1.len(), before.2.len()), (2, 1));
        // the pass that first finds them unreferenced starts their grace
        nothing(&pass(&h).await);
        h.advance(GRACE);
        nothing(&pass(&h).await);
        assert_eq!(artifacts(&h), before);

        h.advance(1);
        let lines = swept(&pass(&h).await);
        assert_eq!(lines.len(), 5, "{lines:?}");
        for line in &lines {
            assert!(line.ends_with("; last held by demo seq 1"), "{line}");
        }
        for id in &before.0 {
            let named = lines
                .iter()
                .filter(|l| l.starts_with(&format!("swept image {id} ")));
            assert_eq!(named.count(), 1, "{id}: {lines:?}");
        }
        for key in before.1.iter().chain(&before.2) {
            let key = key.replace("bundles/", "bundle ");
            assert_eq!(
                lines.iter().filter(|l| l.contains(&key)).count(),
                1,
                "{key}"
            );
        }
        assert_eq!(artifacts(&h), (vec![], vec![], vec![]));
        assert!(!h.store.records().keys().any(|k| k.starts_with("sweep/")));
        assert!(h.images.untagged.lock().unwrap().len() == 2);
        // the sweep's lines count as something done; then there is nothing
        let lines = pass(&h).await;
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("nothing to do"), "{lines:?}");

        // Recreated after its sweep: built again, and ready.
        h.ready("demo", json!({})).await;
        assert_eq!(h.builder.greetings().len(), 4);
        consistent(&h);
    }
}

#[tokio::test]
async fn a_reuser_whose_whole_life_falls_between_two_passes_is_named_last_holder() {
    let h = Harness::new();
    destroyed_and_found(&h).await;
    h.ready("bb", json!({})).await;
    assert_eq!(h.builder.greetings().len(), 2, "bb reused demo's builds");
    h.destroyed("bb").await;
    nothing(&pass(&h).await);
    h.advance(GRACE + 1);
    let lines = swept(&pass(&h).await);
    assert_eq!(lines.len(), 6, "{lines:?}");
    let bundles = lines.iter().filter(|l| l.starts_with("swept bundle "));
    let holders: BTreeSet<_> = bundles.map(|l| l.rsplit("; ").next().unwrap()).collect();
    assert_eq!(
        holders,
        BTreeSet::from(["last held by bb seq 1", "last held by demo seq 1"])
    );
    for line in lines.iter().filter(|l| !l.starts_with("swept bundle ")) {
        assert!(line.ends_with("; last held by bb seq 1"), "{line}");
    }
}

#[tokio::test]
async fn a_shared_build_and_a_reused_bundle_stay_while_a_live_staging_references_them() {
    let h = Harness::new();
    let ready = h.ready("demo", json!({})).await;
    h.ready("other", json!({})).await;
    assert_eq!(h.builder.greetings().len(), 2, "one build each, shared");
    let destroyed = h.now().as_secs();
    h.destroyed("demo").await;
    let (_, entries, bundles) = artifacts(&h);
    assert_eq!(bundles.len(), 2);

    // other lives on: created again with the same refs before it expires
    let lines = passes_until(&h, destroyed + GRACE + 3 * INTERVAL, Some("other")).await;
    assert_eq!(lines.len(), 1, "only demo's own bundle goes: {lines:?}");
    assert!(lines[0].ends_with("; last held by demo seq 1"), "{lines:?}");
    let now = artifacts(&h);
    assert_eq!(now.0, ids(&ready).into_iter().collect::<Vec<_>>());
    for id in &now.0 {
        assert_eq!(h.docker.tags_of(id).len(), 1, "{id} keeps its tag");
    }
    assert_eq!(now.1, entries);
    assert_eq!(now.2.len(), 1, "other's bundle, reused by each of its seqs");
    assert!(h.seq("other").await > 2);
    consistent(&h);
}

#[tokio::test]
async fn a_failed_staging_keeps_its_artifacts_until_twice_the_ttl_after_its_destroy_at_its_ttl() {
    let h = Harness::new();
    *h.iac.fail.lock().unwrap() = Some("Error: port is already allocated".into());
    h.create("demo", json!({})).await.unwrap();
    let failed = h.run("demo", 1).await;
    assert_eq!(failed.error.unwrap().step, "apply");
    *h.iac.fail.lock().unwrap() = None;
    let before = artifacts(&h);
    assert_eq!((before.0.len(), before.1.len(), before.2.len()), (2, 2, 1));

    // its TTL queues its destroy; until that runs, and after, all stays
    while h.seq("demo").await == 1 {
        h.advance(INTERVAL);
        assert!(swept(&pass(&h).await).is_empty());
    }
    assert_eq!(h.run("demo", 2).await.status, Status::Destroyed);
    let destroyed = h.now().as_secs();
    h.advance(INTERVAL - 1);
    let mut lines = Vec::new();
    while h.now().as_secs() <= destroyed + GRACE {
        assert_eq!(artifacts(&h), before);
        lines = swept(&pass(&h).await);
        assert!(lines.is_empty(), "{lines:?}");
        h.advance(INTERVAL);
    }
    for _ in 0..2 {
        lines.extend(swept(&pass(&h).await));
        h.advance(INTERVAL);
    }
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert_eq!(artifacts(&h), (vec![], vec![], vec![]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_converging_seq_keeps_the_images_it_holds_before_any_bundle_names_them() {
    let h = Harness::new();
    let ready = destroyed_and_found(&h).await;
    h.create("bb", json!({})).await.unwrap();
    // bb's bundle write is held: its builds are recorded, no bundle names them
    let release = h.store.hold(|key, _| key.starts_with("bundles/"));
    let (_, run) = h.spawn_run("bb", 1);
    h.store.entered.notified().await;
    let start = h.now().as_secs();
    let lines = passes_until(&h, start + GRACE + 2 * INTERVAL, None).await;
    assert_eq!(lines.len(), 1, "demo's bundle alone: {lines:?}");
    let now = artifacts(&h);
    assert_eq!(now.0, ids(&ready).into_iter().collect::<Vec<_>>());
    assert_eq!(now.1.len(), 2);
    release.send(()).unwrap();
    assert_eq!(run.await.unwrap().unwrap().status, Status::Ready);
    consistent(&h);
}

#[tokio::test]
async fn an_image_tagged_by_hand_keeps_that_tag_and_stays_and_others_images_are_never_touched() {
    let docker = Arc::new(FakeDocker::default());
    let h = Harness::with("test", docker.clone());
    let other = Harness::with("other", docker.clone());
    let theirs = ids(&other.ready("demo", json!({})).await);
    let ready = h.ready("demo", json!({})).await;
    let (hello, web) = (&ready.builds["hello"].digest, &ready.builds["web"].digest);
    let issued = docker.tags_of(hello);
    docker.tag(hello, "mine:keep");
    // labelled with this instance, with no tag Sandcastle issued on record
    docker.build("sha256:stray", "", "stray:1", "test");
    docker.build("sha256:held", "", "held:1", "test");
    let demo = BuildRef {
        name: "demo".into(),
        seq: 1,
    };
    let held = sweep::image_key("sha256:held");
    sweep::hold(&*h.store, &held, "sha256:held", &demo, Take::Made(None)).unwrap();
    let records = other.store.records();

    h.destroyed("demo").await;
    nothing(&pass(&h).await);
    h.advance(GRACE + 1);
    let lines = swept(&pass(&h).await);
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert!(lines.contains(&format!(
        "untagged image {hello} ({}); it stays, still tagged mine:keep; last held by demo seq 1",
        issued[0]
    )));
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with(&format!("swept image {web} ")))
    );
    assert_eq!(docker.tags_of(hello), ["mine:keep"]);
    assert!(!docker.holds(web));
    for id in ["sha256:stray", "sha256:held"]
        .into_iter()
        .chain(theirs.iter().map(String::as_str))
    {
        assert!(docker.holds(id) && !docker.tags_of(id).is_empty(), "{id}");
    }
    assert_eq!(other.store.records(), records);
    assert!(!h.store.records().keys().any(|k| k.starts_with("builds/")));
    // later passes say nothing more of it
    h.advance(GRACE + 1);
    nothing(&pass(&h).await);
    nothing(&pass(&h).await);

    // its entries went: a later need is a miss, built again
    h.ready("demo", json!({})).await;
    assert_eq!(h.builder.greetings().len(), 4);
    assert_eq!(docker.tags_of(hello).len(), 2);
    consistent(&h);
}

#[tokio::test]
async fn recreated_before_its_sweep_a_staging_reuses_build_and_bundle_and_they_outlive_the_old_grace()
 {
    let h = Harness::new();
    let first = h.now().as_secs();
    destroyed_and_found(&h).await;
    let before = artifacts(&h);
    h.advance(INTERVAL);
    h.ready("demo", json!({})).await;
    assert_eq!(h.builder.greetings().len(), 2, "no new build");
    assert_eq!(h.iac.applies.lock().unwrap().len(), 2);
    assert_eq!(artifacts(&h), before, "the same bundle");
    let lines = passes_until(&h, first + GRACE + 3 * INTERVAL, Some("demo")).await;
    assert!(lines.is_empty(), "{lines:?}");
    assert_eq!(artifacts(&h), before);
    consistent(&h);
}

#[tokio::test]
async fn a_hold_taken_and_released_between_two_passes_restarts_the_grace() {
    let h = Harness::new();
    let ready = destroyed_and_found(&h).await;
    let found = h.now().as_secs();
    h.advance(2 * INTERVAL);
    h.ready("bb", json!({})).await;
    h.destroyed("bb").await;
    h.advance(INTERVAL);
    // found unreferenced again: a full grace from now
    nothing(&pass(&h).await);
    let again = h.now().as_secs();
    h.advance(found + GRACE + 1 - h.now().as_secs());
    let lines = swept(&pass(&h).await);
    assert_eq!(lines.len(), 1, "demo's bundle alone: {lines:?}");
    assert!(lines[0].starts_with("swept bundle "), "{lines:?}");
    assert_eq!(artifacts(&h).0, ids(&ready).into_iter().collect::<Vec<_>>());
    h.advance(again + GRACE - h.now().as_secs());
    nothing(&pass(&h).await);
    h.advance(1);
    let lines = swept(&pass(&h).await);
    assert_eq!(lines.len(), 5, "images, entries and bb's bundle: {lines:?}");
    assert_eq!(artifacts(&h), (vec![], vec![], vec![]));
}

#[tokio::test]
async fn sweep_records_outlive_a_restart_and_two_ops_on_one_store_agree() {
    let mut h = Harness::new();
    destroyed_and_found(&h).await;
    let found = h.now().as_secs();
    let second = h.new_ops();
    h.advance(INTERVAL);
    nothing(&sandcastle_server::reconcile(&second).await);
    h.restart();
    h.advance(found + GRACE - h.now().as_secs());
    nothing(&pass(&h).await);
    h.advance(1);
    let lines = swept(&sandcastle_server::reconcile(&second).await);
    assert_eq!(lines.len(), 5, "{lines:?}");
    nothing(&pass(&h).await);
}

/// `demo` ready, destroyed and past its grace: the next pass removes it.
async fn eligible(h: &Harness) -> ResultBlock {
    let ready = destroyed_and_found(h).await;
    h.advance(GRACE + 1);
    ready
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
    let ready = eligible(&h).await;
    let hello = ready.builds["hello"].digest.clone();
    let key = sweep::image_key(&hello);
    let release = h.store.hold(move |k, v| k == key && is_mark(k, v));
    let pass = spawn_pass(&h);
    h.store.entered.notified().await;
    let bb = h.ready("bb", json!({})).await;
    assert_eq!(bb.builds["hello"].digest, hello);
    release.send(()).unwrap();
    let lines = pass.await.unwrap();
    assert!(!lines.iter().any(|l| l.contains(&hello)), "{lines:?}");
    assert!(h.docker.holds(&hello));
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
    let ready = eligible(&h).await;
    assert_eq!(ready.builds["hello"].digest, id);

    let key = sweep::image_key(&id);
    let release = h.store.hold(move |k, v| k == key && is_mark(k, v));
    let pass = spawn_pass(&h);
    h.store.entered.notified().await;
    // cc claims the twin key; bb waits on its claim, then takes its image
    let build = h.gates.hold("build", "cc");
    h.create("cc", json!({"hello": "twin"})).await.unwrap();
    let (_, cc) = h.spawn_run("cc", 1);
    h.gates.entered.notified().await;
    h.create("bb", json!({"hello": "twin"})).await.unwrap();
    let (_, bb) = h.spawn_run("bb", 1);
    h.clock.until_sleeping(1).await;
    build.send(()).unwrap();
    let cc = cc.await.unwrap().unwrap();
    // bb polls the claim on the clock: its next poll finds the image
    let mut bb = bb;
    let bb = tokio::select! {
        bb = &mut bb => bb,
        () = h.clock.until_sleeping(1) => {
            h.advance(1);
            bb.await
        }
    };
    let bb = bb.unwrap().unwrap();
    assert_eq!(
        (cc.status, bb.status),
        (Status::Ready, Status::Ready),
        "{:?}",
        cc.error
    );
    assert!(!bb.builds["hello"].built && bb.builds["hello"].digest == id);
    release.send(()).unwrap();
    let lines = pass.await.unwrap();
    assert!(!lines.iter().any(|l| l.contains(&id)), "{lines:?}");
    assert!(h.docker.holds(&id));
    consistent(&h);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_apply_finding_its_bundle_after_the_reference_check_makes_the_removal_lose() {
    let h = Harness::new();
    eligible(&h).await;
    let before = artifacts(&h);
    let release = h
        .store
        .hold(|k, v| k.starts_with(sweep::BUNDLES) && is_mark(k, v));
    let pass = spawn_pass(&h);
    h.store.entered.notified().await;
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
        let ready = destroyed_and_found(&h).await;
        let hello = ready.builds["hello"].digest.clone();
        let (name, seq) = if bundle { ("demo", 3) } else { ("bb", 1) };
        h.create(name, json!({})).await.unwrap();
        let journal = format!("journal/{name}");
        let release = h.store.hold(move |key, value| {
            let value: Value = serde_json::from_slice(value).unwrap_or_default();
            key == journal
                && if bundle {
                    value["pending"]["bundle"].is_string()
                } else {
                    value["result"]["builds"]["hello"].is_object()
                }
        });
        let (_, run) = h.spawn_run(name, seq);
        h.store.entered.notified().await;
        let start = h.now().as_secs();
        let lines = passes_until(&h, start + GRACE + INTERVAL, None).await;
        assert!(h.docker.holds(&hello));
        let (_, entries, bundles) = artifacts(&h);
        assert!(entries.iter().any(|e| lines.iter().all(|l| !l.contains(e))));
        if bundle {
            assert!(lines.is_empty(), "{lines:?}");
            assert_eq!(bundles.len(), 1);
        } else {
            // web, not held yet, went with demo's bundle
            assert_eq!(lines.len(), 3, "{lines:?}");
        }
        release.send(()).unwrap();
        assert_eq!(run.await.unwrap().unwrap().status, Status::Ready);
        consistent(&h);
    }
}

#[tokio::test]
async fn a_rebuild_of_the_same_id_while_its_removal_is_paused_outlives_the_removal() {
    let h = Harness::new();
    let ready = eligible(&h).await;
    let hello = ready.builds["hello"].digest.clone();
    let issued = h.docker.tags_of(&hello);
    let release = h.gates.hold("untag", &issued[0]);
    let pass = spawn_pass(&h);
    h.gates.entered.notified().await;
    // marked removing: bb takes it as absent and builds the same ID again
    let bb = h.ready("bb", json!({})).await;
    assert!(bb.builds["hello"].built && bb.builds["hello"].digest == hello);
    let rebuilt = h.docker.tags_of(&hello);
    assert_eq!(rebuilt.len(), 2);
    release.send(()).unwrap();
    let lines = pass.await.unwrap();
    let kept: Vec<_> = rebuilt.into_iter().filter(|t| *t != issued[0]).collect();
    // what it saw went, the image stays with what bb's build issued
    let named: Vec<_> = lines.iter().filter(|l| l.contains(&hello)).collect();
    assert_eq!(
        named,
        [&format!(
            "untagged image {hello} ({}); it stays, still tagged {}; last held by demo seq 1",
            issued[0], kept[0]
        )]
    );
    assert_eq!(h.docker.tags_of(&hello), kept);
    assert!(artifacts(&h).1.len() == 2);
    consistent(&h);
}

#[tokio::test]
async fn a_hit_on_a_second_key_of_one_id_interleaved_with_its_sweep_builds_it_anew() {
    let h = Harness::new();
    twin(&h);
    let id = format!("sha256:{}", "cd".repeat(32));
    let greeting = "hello from main\n".to_owned();
    h.builder.ids.lock().unwrap().insert(greeting, id.clone());
    h.ready("tw", json!({"hello": "twin"})).await;
    h.destroyed("tw").await;
    eligible(&h).await;
    let issued = h.docker.tags_of(&id);
    assert_eq!(issued.len(), 2, "one tag per key's build");
    let entries = artifacts(&h).1;
    assert_eq!(entries.len(), 3);

    let release = h.gates.hold("untag", &issued[0]);
    let pass = spawn_pass(&h);
    h.gates.entered.notified().await;
    let bb = h.ready("bb", json!({"hello": "twin"})).await;
    assert!(bb.builds["hello"].built && bb.builds["hello"].digest == id);
    release.send(()).unwrap();
    pass.await.unwrap();
    let tags = h.docker.tags_of(&id);
    assert_eq!(tags.len(), 1);
    assert!(!issued.contains(&tags[0]));
    // the first key's entry went; the second names the image built anew
    assert_eq!(artifacts(&h).1.len(), 2);
    consistent(&h);
}

#[tokio::test]
async fn overlapping_passes_remove_each_artifact_once_and_neither_fails() {
    let h = Harness::new();
    let ready = eligible(&h).await;
    let before = artifacts(&h);
    let issued = h.docker.tags_of(&ready.builds["hello"].digest);
    let release = h.gates.hold("untag", &issued[0]);
    let first = spawn_pass(&h);
    h.gates.entered.notified().await;
    let second = sandcastle_server::reconcile(&h.new_ops()).await;
    release.send(()).unwrap();
    let first = first.await.unwrap();
    let mut all = swept(&first);
    all.extend(swept(&second));
    assert_eq!(all.len(), 5, "{first:?} {second:?}");
    for id in &before.0 {
        let named = all
            .iter()
            .filter(|l| l.starts_with(&format!("swept image {id} ")));
        assert_eq!(named.count(), 1, "{id}: {all:?}");
    }
    for key in before.1.iter().chain(&before.2) {
        let key = key.replace("bundles/", "bundle ");
        assert_eq!(all.iter().filter(|l| l.contains(&key)).count(), 1, "{key}");
    }
    assert_eq!(artifacts(&h), (vec![], vec![], vec![]));
}

#[tokio::test]
async fn holds_taken_before_a_destroy_end_there_also_once_the_name_is_created_again() {
    let h = Harness::new();
    twin(&h);
    let old = h.ready("demo", json!({})).await;
    let old_bundle = artifacts(&h).2[0].replace("bundles/", "swept bundle ");
    h.destroyed("demo").await;
    // created again with another hello before any pass saw it destroyed
    let refs = json!({"hello": "twin"});
    let new = h.ready("demo", refs.clone()).await;
    let hello = &old.builds["hello"].digest;
    assert_ne!(new.builds["hello"].digest, *hello);
    assert_eq!(new.builds["web"].digest, old.builds["web"].digest);
    let current = artifacts(&h);

    let start = h.now().as_secs();
    let lines = passes_keeping(&h, start + GRACE + 3 * INTERVAL, Some(("demo", refs))).await;
    assert_eq!(
        lines.len(),
        3,
        "the old hello, its entry, the old bundle: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with(&format!("swept image {hello} ")))
    );
    assert!(
        lines.iter().any(|l| l.starts_with(&old_bundle)),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .all(|l| l.ends_with("; last held by demo seq 1"))
    );
    let now = artifacts(&h);
    assert_eq!(now.0, ids(&new).into_iter().collect::<Vec<_>>());
    assert_eq!(now.1.len(), 2);
    assert_eq!(now.2.len(), 1);
    assert!(current.2.contains(&now.2[0]), "the current bundle stays");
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
    h.destroyed("demo").await;
    nothing(&pass(&h).await);
    h.advance(GRACE + 1);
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
        eligible(&h).await;
        let bundle = artifacts(&h).2[0].clone();
        let gate = bundle.clone();
        let first = h.store.hold_delete(move |k| k == gate);
        let a = spawn_pass(&h);
        h.store.entered.notified().await;
        // demo again: it meets the mark, holds the bundle as made and
        // writes it anew
        h.create("demo", json!({})).await.unwrap();
        let gate = bundle.clone();
        let write = h.store.hold(move |k, _| k == gate);
        let (_, run) = h.spawn_run("demo", 3);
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

/// The hit's entry is gone, also when another key has built the same ID
/// again (and made its sweep record anew) before the hold lands.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hit_whose_hold_lands_after_the_whole_removal_builds_the_image_anew() {
    for other in [false, true] {
        hit_after_the_removal(other).await;
    }
}

async fn hit_after_the_removal(other: bool) {
    let h = Harness::new();
    twin(&h);
    let ready = eligible(&h).await;
    let hello = ready.builds["hello"].digest.clone();
    let greeting = "hello from main\n".to_owned();
    h.builder
        .ids
        .lock()
        .unwrap()
        .insert(greeting, hello.clone());
    let key = sweep::image_key(&hello);
    let release = h.store.hold(move |k, v| {
        let v: Value = serde_json::from_slice(v).unwrap_or_default();
        k == key && v["holds"]["bb"].is_u64()
    });
    h.create("bb", json!({})).await.unwrap();
    let (_, run) = h.spawn_run("bb", 1);
    h.store.entered.notified().await;
    let lines = swept(&pass(&h).await);
    let named = format!("swept image {hello} ");
    assert!(lines.iter().any(|l| l.starts_with(&named)), "{lines:?}");
    assert!(!h.docker.holds(&hello));
    if other {
        let cc = h.ready("cc", json!({"hello": "twin"})).await;
        assert!(cc.builds["hello"].built && cc.builds["hello"].digest == hello);
    }
    release.send(()).unwrap();
    let bb = run.await.unwrap().unwrap();
    assert_eq!(bb.status, Status::Ready, "{:?}", bb.error);
    assert!(bb.builds["hello"].built && bb.builds["hello"].digest == hello);
    assert_eq!(
        entries_of(&h, &hello),
        1 + usize::from(other),
        "one per key"
    );
    consistent(&h);
}

/// A pass paused in a removal that another pass finished acts on nothing
/// of a later removal of the same image ID: one Docker refused stays marked
/// for a later pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paused_pass_leaves_a_later_removal_of_the_same_id_to_a_later_pass() {
    let h = Harness::new();
    let ready = eligible(&h).await;
    let hello = ready.builds["hello"].digest.clone();
    let entry = entries_naming(&h, &hello).remove(0);
    let gate = entry.clone();
    let old = h.store.hold_delete(move |k| k == gate);
    let a = spawn_pass(&h);
    h.store.entered.notified().await;
    let b = swept(&pass(&h).await);
    assert!(b.iter().any(|l| l.contains(&entry)), "{b:?}");
    assert!(!h.docker.holds(&hello));

    // built again (the same ID, a new tag), destroyed, past a new grace;
    // Docker refuses the new tag
    let again = h.ready("demo", json!({})).await;
    assert_eq!(again.builds["hello"].digest, hello);
    let tag = h.docker.tags_of(&hello).remove(0);
    h.destroyed("demo").await;
    nothing(&pass(&h).await);
    h.advance(GRACE + 1);
    h.docker.refused.lock().unwrap().insert(tag.clone());
    let c = swept(&pass(&h).await);
    assert!(!c.iter().any(|l| l.contains(&hello)), "{c:?}");

    old.send(()).unwrap();
    let a = swept(&a.await.unwrap());
    assert!(!a.iter().any(|l| l.contains(&tag)), "{a:?}");
    let key = sweep::image_key(&hello);
    let record = h.store.get(&key).unwrap().expect("the later removal's");
    assert!(is_mark(&key, &record.value));
    assert_eq!(h.docker.tags_of(&hello), std::slice::from_ref(&tag));

    h.docker.refused.lock().unwrap().clear();
    let d = swept(&pass(&h).await);
    let named = format!("swept image {hello} (untagged {tag}); last held by demo seq 3");
    assert!(d.contains(&named), "{d:?}");
    assert!(d.iter().any(|l| l.contains(&entry)), "{d:?}");
    assert!(!h.docker.holds(&hello));
    assert_eq!(entries_of(&h, &hello), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rebuild_of_one_key_and_a_hit_on_another_of_one_id_outlive_its_paused_removal() {
    let h = Harness::new();
    twin(&h);
    let id = format!("sha256:{}", "ef".repeat(32));
    let greeting = "hello from main\n".to_owned();
    h.builder.ids.lock().unwrap().insert(greeting, id.clone());
    h.ready("tw", json!({"hello": "twin"})).await;
    h.destroyed("tw").await;
    eligible(&h).await;
    assert_eq!(entries_of(&h, &id), 2);
    let issued = h.docker.tags_of(&id);
    let release = h.gates.hold("untag", &issued[0]);
    let pass = spawn_pass(&h);
    h.gates.entered.notified().await;
    // bb needs the first key, cc the second, while the removal is paused
    let bb = h.ready("bb", json!({})).await;
    let cc = h.ready("cc", json!({"hello": "twin"})).await;
    release.send(()).unwrap();
    pass.await.unwrap();
    for r in [&bb, &cc] {
        assert_eq!(r.status, Status::Ready, "{:?}", r.error);
        assert_eq!(r.builds["hello"].digest, id);
    }
    assert!(h.docker.holds(&id));
    assert!(h.docker.tags_of(&id).iter().all(|t| !issued.contains(t)));
    assert_eq!(entries_of(&h, &id), 2, "each live key keeps its entry");
    // and they live on past a grace
    let start = h.now().as_secs();
    let lines = passes_until(&h, start + GRACE + INTERVAL, None).await;
    assert!(!lines.iter().any(|l| l.contains(&id)), "{lines:?}");
    assert_eq!(entries_of(&h, &id), 2);
    consistent(&h);
}
