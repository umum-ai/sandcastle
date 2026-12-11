//! Two agents can create and run different stagings concurrently over MCP.
//! At `limits.stagings`, admission refuses a new or destroyed name without
//! writing anything but still allows updates to live stagings.

use crate::common;

use common::{BASE, Harness, KEY, block, call, call_as, last_event, token_for};
use sandcastle_core::{providers::Prober, staging::Status};
use serde_json::{Value, json};

/// The `at` of the first event of `step` with `kind` in a seq's log.
async fn at(h: &Harness, name: &str, kind: &str, step: &str) -> String {
    let logs = h.logs(name, 1).await.unwrap();
    let event = logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["event"] == kind && e["step"] == step)
        .cloned()
        .unwrap_or_else(|| panic!("no {kind} {step} in {logs}"));
    event["at"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn two_stagings_converge_interleaved_and_both_reach_ready() {
    let h = Harness::new();
    // One agent can create a staging while another is still resolving its refs.
    let resolved = h.gates.hold("resolve", "demo/hello");
    let token = token_for(KEY, "second-agent", BASE, 4_000_000_000);
    let router = h.router.clone();
    let pending = tokio::spawn(async move {
        let args = json!({"name": "bb", "overrides": {"web": "feature"}});
        call_as(router, &token, "create_staging", args).await
    });
    h.gates.entered.notified().await;
    h.create("aa", json!({})).await.unwrap();
    resolved.send(()).unwrap();
    let handle = pending.await.unwrap().unwrap();
    let id = handle["request_id"].as_str().unwrap();
    assert_eq!(h.receipt(id)["actor"], "second-agent");
    let release = h.gates.hold("apply", "aa");
    let converge = h.converge_as(&h.executor.last("aa"));
    let aa = converge.run("aa", 1);
    let bb = async {
        h.gates.entered.notified().await;
        // aa is held in its apply while bb runs every step of its own
        let bb = h.run("bb", 1).await;
        release.send(()).unwrap();
        bb
    };
    let (aa, bb) = tokio::join!(aa, bb);
    let aa = aa.unwrap();
    assert_eq!((aa.status, bb.status), (Status::Ready, Status::Ready));
    assert_eq!(h.executor.starts(), [("aa".into(), 1), ("bb".into(), 1)]);
    // aa's apply spans bb's build
    let (aa_from, aa_to) = (
        at(&h, "aa", "started", "apply").await,
        at(&h, "aa", "ended", "apply").await,
    );
    let bb_build = at(&h, "bb", "started", "build").await;
    assert!(
        aa_from <= bb_build && bb_build < aa_to,
        "{aa_from} {bb_build} {aa_to}"
    );
    for staging in [&aa, &bb] {
        for (svc, url) in &staging.urls {
            let page = h.targets.get(url).await.unwrap().body;
            assert!(page.contains(&staging.composition[svc].sha), "{page}");
        }
    }
}

fn limit_refusal(error: &str) {
    assert!(error.starts_with("staging_limit: "), "{error}");
    assert!(error.contains("limits.stagings) is 3"), "{error}");
}

#[tokio::test]
async fn the_limit_refuses_a_new_or_destroyed_name_writing_nothing_and_admits_an_update() {
    let h = Harness::new();
    h.ready("old", json!({})).await;
    h.destroyed("old").await;
    h.ready("aa", json!({})).await;
    *h.builder.fail.lock().unwrap() = Some("no".into());
    h.create("bb", json!({})).await.unwrap();
    h.run("bb", 1).await;
    *h.builder.fail.lock().unwrap() = None;
    // converging, failed and ready all count
    h.create("cc", json!({})).await.unwrap();

    let before = h.store.records();
    for name in ["dd", "old"] {
        limit_refusal(&h.create(name, json!({})).await.unwrap_err());
        assert_eq!(h.store.records(), before, "{name}");
    }
    let old = block(h.get("old").await.unwrap());
    assert_eq!((old.seq, old.status), (2, Status::Destroyed));
    assert_eq!(last_event(&h, "old", 2).await["status"], "destroyed");
    let error = h.get("dd").await.unwrap_err();
    assert!(error.starts_with("not_found: "), "{error}");
    let listed = h.list().await.unwrap();
    let names: Vec<&str> = listed["stagings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["aa", "bb", "cc"]);

    // an update of a live name takes no slot
    let handle = h.create("aa", json!({"web": "feature"})).await.unwrap();
    assert_eq!((&handle["name"], &handle["seq"]), (&json!("aa"), &json!(2)));
    // once one is destroyed, its slot is free again
    h.run("aa", 2).await;
    h.destroyed("aa").await;
    assert_eq!(h.create("dd", json!({})).await.unwrap()["seq"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_creates_racing_for_the_last_slot_admit_exactly_one() {
    let h = Harness::new();
    h.create("aa", json!({})).await.unwrap();
    h.create("bb", json!({})).await.unwrap();
    // cc has read the slots and is held at its write of them
    let release = h.store.hold(|key, _| key == "live");
    let router = h.router.clone();
    let cc =
        tokio::spawn(async move { call(router, "create_staging", json!({"name": "cc"})).await });
    h.store.entered.notified().await;
    let dd = h.create("dd", json!({})).await;
    release.send(()).unwrap();
    let cc = cc.await.unwrap();

    assert_eq!(dd.unwrap()["seq"], 1);
    limit_refusal(&cc.unwrap_err());
    assert!(!h.store.records().contains_key("journal/cc"));
    let listed: Value = h.list().await.unwrap();
    assert_eq!(listed["stagings"].as_array().unwrap().len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recreate_and_a_new_name_racing_for_the_last_slot_admit_exactly_one() {
    // either one has taken the slot and is held at its journal's write
    for (held, other) in [("old", "dd"), ("dd", "old")] {
        let h = Harness::new();
        h.ready("old", json!({})).await;
        h.destroyed("old").await;
        h.create("aa", json!({})).await.unwrap();
        h.create("bb", json!({})).await.unwrap();
        let of = |name: &str| {
            let prefixes = [format!("journal/{name}"), format!("events/{name}/")];
            let dump = h.store.records();
            dump.into_iter()
                .filter(|(k, _)| prefixes.iter().any(|p| k.starts_with(p.as_str())))
                .collect::<Vec<_>>()
        };
        let before = of(other);

        let journal = format!("journal/{held}");
        let release = h.store.hold(move |key, _| key == journal);
        let router = h.router.clone();
        let name = held.to_owned();
        let first =
            tokio::spawn(
                async move { call(router, "create_staging", json!({"name": name})).await },
            );
        h.store.entered.notified().await;
        let refused = h.create(other, json!({})).await;
        release.send(()).unwrap();
        let first = first.await.unwrap().unwrap();

        assert_eq!(first["seq"], if held == "old" { 3 } else { 1 }, "{held}");
        limit_refusal(&refused.unwrap_err());
        assert_eq!(of(other), before, "{held}");
        let listed: Value = h.list().await.unwrap();
        assert_eq!(listed["stagings"].as_array().unwrap().len(), 3, "{held}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stale_recreate_retrying_keeps_the_newer_reservation_of_its_name() {
    let h = Harness::new();
    h.ready("old", json!({})).await;
    h.destroyed("old").await;
    h.create("aa", json!({})).await.unwrap();
    h.create("bb", json!({})).await.unwrap();

    // the stale recreate read old destroyed at 2 and is held at its write
    // of the slot for seq 3
    let release_stale = h.store.hold(|key, _| key == "live");
    let router = h.router.clone();
    let stale =
        tokio::spawn(async move { call(router, "create_staging", json!({"name": "old"})).await });
    h.store.entered.notified().await;
    // meanwhile old is recreated at 3 and destroyed at 4, and a fresh
    // recreate takes the slot for 5 and is held at its journal's write
    h.ready("old", json!({})).await;
    h.destroyed("old").await;
    let release_fresh = h.store.hold(|key, _| key == "journal/old");
    let router = h.router.clone();
    let fresh =
        tokio::spawn(async move { call(router, "create_staging", json!({"name": "old"})).await });
    h.store.entered.notified().await;
    // the stale one retries its slot and is held again at its journal's write
    let release_again = h.store.hold(|key, _| key == "journal/old");
    release_stale.send(()).unwrap();
    h.store.entered.notified().await;

    let before = h.store.records();
    let refused = h.create("dd", json!({})).await;
    limit_refusal(&refused.unwrap_err());
    let after = h.store.records();
    // a log id is random hex and may start with "dd": match the name only
    let of_dd = |k: &String| k.split('/').nth(1) == Some("dd");
    assert!(
        !after.keys().any(of_dd),
        "{:?}",
        after.keys().collect::<Vec<_>>()
    );
    assert_eq!(after, before);

    release_fresh.send(()).unwrap();
    assert_eq!(fresh.await.unwrap().unwrap()["seq"], 5);
    release_again.send(()).unwrap();
    // The journal's watermark supersedes the older request before admission.
    let refused = stale.await.unwrap().unwrap_err();
    assert!(refused.starts_with("superseded:"), "{refused}");
    assert_eq!(h.get("old").await.unwrap()["seq"], 5);
    let listed: Value = h.list().await.unwrap();
    assert_eq!(listed["stagings"].as_array().unwrap().len(), 3);
}
