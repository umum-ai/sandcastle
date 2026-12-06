//! Destroy, list and TTL expiry over MCP (PRD §6.1, §6.6, §7.3, §7.5): a
//! `down` at the next seq runs from what the staging was applied from,
//! verifies that nothing of it remains and, with the next reconciler pass,
//! leaves only its journal and run history; the expiry check `serve` runs
//! queues one automatic `down` per create.

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use common::{FakeDocker, Harness, INTERVAL, TTL, block, sha, ticks_until};
use sandcastle_core::{
    providers::Prober,
    staging::{ResultBlock, Status},
};
use serde_json::json;

fn refused(answer: Result<serde_json::Value, String>, code: &str) {
    let error = answer.unwrap_err();
    assert!(error.starts_with(&format!("{code}: ")), "{error}");
}

/// A reconciler pass through the entry `sandcastle reconcile` calls.
async fn pass(h: &Harness) {
    sandcastle_server::reconcile(&h.ops).await;
}

/// The Store keys of what a staging's builds and applies made: its build
/// index, bundles and sweep records.
fn made(h: &Harness) -> Vec<String> {
    let keys = h.store.records().into_keys();
    keys.filter(|k| {
        ["builds/", "bundles/", "sweep/"]
            .iter()
            .any(|p| k.starts_with(p))
    })
    .collect()
}

fn failed_at_destroy(result: &ResultBlock, remnant: &str) {
    assert_eq!(result.status, Status::Failed);
    let error = result.error.as_ref().unwrap();
    assert_eq!(error.step, "destroy");
    assert!(error.message.contains(remnant), "{}", error.message);
}

#[tokio::test]
async fn destroy_runs_from_what_was_applied_and_leaves_only_the_journal_and_history() {
    let h = Harness::new();
    h.ready("demo", json!({"web": "feature"})).await;
    let state = h.data.path().join("state/demo.tfstate");
    assert!(state.exists() && h.work().join("demo/1").exists());
    // both services and the migration job
    assert_eq!(h.docker.labelled("demo", "test").len(), 3);

    let handle = h.destroy("demo").await.unwrap();
    assert_eq!(
        common::without_id(handle),
        json!({"name": "demo", "seq": 2, "status": "converging"})
    );
    assert_eq!(
        h.executor.starts(),
        [("demo".into(), 1), ("demo".into(), 2)]
    );
    assert_eq!(
        block(h.get("demo").await.unwrap()).status,
        Status::Converging
    );
    // The branches move before the down runs: it must not follow them.
    h.github
        .set_branch("demo/infra", "main", &sha("infra-main-2"));
    h.github
        .set_branch("demo/web", "feature", &sha("web-feature-2"));
    h.github
        .set_branch("demo/hello", "main", &sha("hello-main-2"));

    h.run("demo", 2).await;
    let result = block(h.wait("demo", 2, 0).await.unwrap());
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(result.error, None);
    assert!(result.urls.is_empty());

    let applied = h.iac.applies.lock().unwrap()[0].clone();
    let destroyed = h.iac.destroys.lock().unwrap().clone();
    assert_eq!(destroyed.len(), 1);
    assert_eq!(destroyed[0].module, applied.module);
    assert_eq!(
        applied.module,
        format!("# demo/infra@{}", sha("infra-main"))
    );
    assert_eq!(destroyed[0].request.inputs, applied.request.inputs);
    assert_eq!(destroyed[0].request.env, applied.request.env);
    assert_eq!(applied.request.inputs.refs["web"], sha("web-feature"));

    assert_eq!(h.docker.all(), [] as [common::Container; 0]);
    assert!(!state.exists());
    assert!(!h.work().join("demo").exists());
    // the build index, the bundle and the sweep records of both stay until
    // the next reconciler pass, which removes them with the staging
    let made_before = made(&h);
    let prefixes = ["builds/demo-1/", "bundles/demo-1/", "sweep/demo-1/"];
    for (prefix, n) in prefixes.into_iter().zip([2, 1, 3]) {
        let of = made_before.iter().filter(|k| k.starts_with(prefix));
        assert_eq!(of.count(), n, "{prefix}: {made_before:?}");
    }
    let tagged = h.docker.tags.lock().unwrap().len();
    assert_eq!(tagged, 2);
    pass(&h).await;
    assert_eq!(made(&h), Vec::<String>::new());
    assert!(h.docker.tags.lock().unwrap().is_empty());
    let keys: Vec<String> = h.store.records().into_keys().collect();
    let (history, rest): (Vec<&String>, Vec<&String>) = keys
        .iter()
        .partition(|k| k.starts_with("events/") || k.starts_with("logs/"));
    // the approved config, the journal, the record of the names holding
    // the staging limit's slots and the demo stack's trust, which no
    // removal reaches
    assert_eq!(rest[..3], ["config/current", "journal/demo", "live"]);
    assert_eq!(rest.len(), 4);
    assert!(rest[3].starts_with("trust/"), "{rest:?}");
    assert!(history.contains(&&"events/demo/1".to_owned()));
    assert!(history.contains(&&"events/demo/2".to_owned()));
    // builds, apply, migration, probes and destroy each kept their output
    assert_eq!(history.len() - 2, 7);
    // and the logs still answer, with the links to the full output
    for seq in [1, 2] {
        let logs = h.logs("demo", seq).await.unwrap();
        let events = logs["events"].as_array().unwrap();
        let links = events
            .iter()
            .flat_map(|e| e["links"].as_array().into_iter().flatten());
        for link in links {
            let (status, _, _) = h.open(link.as_str().unwrap()).await;
            assert_eq!(status, 200, "{link}");
        }
    }
    let built = &h.logs("demo", 1).await.unwrap()["events"];
    let built = built
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["step"] == "build" && e["event"] == "ended");
    assert_eq!(built.unwrap()["links"].as_array().unwrap().len(), 2);
    assert_eq!(
        block(h.get("demo").await.unwrap()).status,
        Status::Destroyed
    );
}

#[tokio::test]
async fn a_resource_left_in_the_state_fails_the_destroy_until_it_is_gone() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    *h.iac.leave.lock().unwrap() = Some("docker_volume.data".into());
    let result = h.destroyed("demo").await;
    assert_eq!(result.seq, 2);
    failed_at_destroy(&result, "docker_volume.data");
    // No labelled container remains; the state and the sources are kept.
    assert_eq!(h.docker.labelled("demo", "test"), [] as [String; 0]);
    assert!(h.data.path().join("state/demo.tfstate").exists());
    assert!(h.work().join("demo").exists());
    // a destroy that did not end destroyed removes nothing, even after a
    // pass: its bundles, build entries and image tags stay
    let (kept, tags) = (made(&h), h.docker.tags.lock().unwrap().clone());
    assert!(
        kept.iter().any(|k| k.starts_with("bundles/demo-1/")),
        "{kept:?}"
    );
    assert!(
        kept.iter().any(|k| k.starts_with("builds/demo-1/")),
        "{kept:?}"
    );
    assert_eq!(tags.len(), 2);
    pass(&h).await;
    assert_eq!(made(&h), kept);
    assert_eq!(*h.docker.tags.lock().unwrap(), tags);

    *h.iac.leave.lock().unwrap() = None;
    let result = h.destroyed("demo").await;
    assert_eq!((result.seq, result.status), (3, Status::Destroyed));
    assert!(!h.data.path().join("state/demo.tfstate").exists());
    assert!(!h.work().join("demo").exists());
    pass(&h).await;
    assert_eq!(made(&h), Vec::<String>::new());
    assert!(h.docker.tags.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_labelled_container_outside_the_state_fails_the_destroy_until_it_is_gone() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    h.docker.load("sidecar", "");
    h.docker
        .run("stray-sidecar", "demo", "test", "sidecar", "x", "sidecar");
    let result = h.destroyed("demo").await;
    failed_at_destroy(&result, "stray-sidecar");
    assert!(h.iac.state_dir.join("demo.tfstate").exists());

    h.docker.remove("stray-sidecar");
    let result = h.destroyed("demo").await;
    assert_eq!((result.seq, result.status), (3, Status::Destroyed));
    assert_eq!(h.docker.all(), [] as [common::Container; 0]);
}

#[tokio::test]
async fn a_failed_staging_with_part_of_its_resources_applied_is_destroyed() {
    let h = Harness::new();
    *h.iac.fail.lock().unwrap() = Some("Error: port is already allocated".into());
    h.create("demo", json!({})).await.unwrap();
    let result = h.run("demo", 1).await;
    assert_eq!(result.error.unwrap().step, "apply");
    assert_eq!(h.docker.labelled("demo", "test").len(), 1);
    *h.iac.fail.lock().unwrap() = None;

    let result = h.destroyed("demo").await;
    assert_eq!((result.seq, result.status), (2, Status::Destroyed));
    assert_eq!(h.iac.destroys.lock().unwrap().len(), 1);
    assert_eq!(h.docker.all(), [] as [common::Container; 0]);
    assert!(!h.work().join("demo").exists());
}

#[tokio::test]
async fn a_failed_staging_with_nothing_applied_is_destroyed_without_the_iac() {
    let h = Harness::new();
    *h.builder.fail.lock().unwrap() = Some("Dockerfile:3: unknown instruction".into());
    h.create("demo", json!({})).await.unwrap();
    assert_eq!(h.run("demo", 1).await.error.unwrap().step, "build");

    let result = h.destroyed("demo").await;
    assert_eq!((result.seq, result.status), (2, Status::Destroyed));
    assert!(h.iac.destroys.lock().unwrap().is_empty());
    assert!(!h.work().join("demo").exists());
}

#[tokio::test]
async fn a_staging_whose_apply_failed_at_init_is_destroyed_without_the_iac() {
    let h = Harness::new();
    *h.iac.init.lock().unwrap() = Some("Error: Failed to install provider".into());
    h.create("demo", json!({})).await.unwrap();
    assert_eq!(h.run("demo", 1).await.error.unwrap().step, "apply");
    assert_eq!(h.docker.all(), [] as [common::Container; 0]);

    // init still fails, but nothing is managed: the IaC destroy is skipped.
    let result = h.destroyed("demo").await;
    assert_eq!((result.seq, result.status), (2, Status::Destroyed));
    assert!(h.iac.destroys.lock().unwrap().is_empty());
    assert!(!h.work().join("demo").exists());
}

#[tokio::test]
async fn a_failed_iac_destroy_names_what_remains_and_keeps_the_files() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    *h.iac.init.lock().unwrap() = Some("Error: Failed to install provider".into());
    let result = h.destroyed("demo").await;
    let excerpt = &result.error.as_ref().unwrap().excerpt;
    assert!(excerpt.ends_with("Failed to install provider"), "{excerpt}");
    for remnant in [
        "tofu init failed",
        "docker_container.hello",
        "docker_container.web",
        "sandcastle_test_demo_hello",
        "sandcastle_test_demo_web",
    ] {
        failed_at_destroy(&result, remnant);
    }
    assert!(h.data.path().join("state/demo.tfstate").exists());
    assert!(h.work().join("demo/1").exists());

    *h.iac.init.lock().unwrap() = None;
    let result = h.destroyed("demo").await;
    assert_eq!((result.seq, result.status), (3, Status::Destroyed));
    assert_eq!(h.docker.all(), [] as [common::Container; 0]);
}

#[tokio::test]
async fn an_unknown_staging_is_refused_and_nothing_is_written_or_started() {
    let h = Harness::new();
    let before = h.store.records();
    refused(h.destroy("nope").await, "not_found");
    assert_eq!(h.store.records(), before);
    assert_eq!(h.executor.starts(), [] as [(std::string::String, u64); 0]);
}

#[tokio::test]
async fn a_destroyed_name_answers_destroyed_and_changes_nothing() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    h.destroyed("demo").await;
    let before = h.store.records();
    let answer = h.destroy("demo").await.unwrap();
    assert_eq!(
        common::without_id(answer),
        json!({"name": "demo", "seq": 2, "status": "destroyed"})
    );
    assert_eq!(h.store.records(), before);
    assert_eq!(h.executor.starts().len(), 2);
}

#[tokio::test]
async fn a_destroyed_name_is_created_again_at_the_next_seq() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    h.destroyed("demo").await;
    h.advance(600);
    let created = h.now().as_secs();
    let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
    assert_eq!(
        (&handle["name"], &handle["seq"]),
        (&json!("demo"), &json!(3))
    );
    let result = h.run("demo", 3).await;
    assert_eq!((result.seq, result.status), (3, Status::Ready));
    assert_eq!(result.composition["web"].requested, "feature");
    assert_eq!(
        result.expires_at,
        sandcastle_core::staging::rfc3339(Duration::from_secs(created + TTL))
    );
}

#[tokio::test]
async fn list_answers_the_live_stagings_only() {
    let h = Harness::new();
    h.ready("gone", json!({})).await;
    h.destroyed("gone").await;
    h.ready("up", json!({})).await;
    *h.builder.fail.lock().unwrap() = Some("no".into());
    // contents no build made yet: a miss, whose build fails
    h.create("broke", json!({"hello": "feature"}))
        .await
        .unwrap();
    h.run("broke", 1).await;
    *h.builder.fail.lock().unwrap() = None;
    h.create("going", json!({})).await.unwrap();

    let mut expected = Vec::new();
    for (name, status) in [
        ("broke", "failed"),
        ("going", "converging"),
        ("up", "ready"),
    ] {
        let result = block(h.get(name).await.unwrap());
        expected.push(json!({
            "name": name, "seq": 1, "status": status, "approval": null, "attention": null,
            "expires_at": result.expires_at, "composition": result.composition,
        }));
    }
    assert_eq!(h.list().await.unwrap(), json!({"stagings": expected}));
}

#[tokio::test]
async fn expiry_destroys_a_staging_once_at_the_first_tick_past_expires_at() {
    let h = Harness::new();
    let _expiry = h.serve_background();
    h.advance(5);
    let expires = h.now().as_secs() + TTL;
    h.ready("demo", json!({})).await;
    ticks_until(&h, expires, "demo", 1).await;
    // The first tick at or past expires_at admitted exactly one down.
    assert!(h.now().as_secs() < expires + INTERVAL);
    assert_eq!(
        h.executor.starts(),
        [("demo".into(), 1), ("demo".into(), 2)]
    );
    h.run("demo", 2).await;
    let result = block(h.wait("demo", 2, 0).await.unwrap());
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(h.docker.all(), [] as [common::Container; 0]);
    // the automatic down logged its run like any other
    let logs = h.logs("demo", 2).await.unwrap();
    let events = logs["events"].as_array().unwrap();
    assert_eq!(events[0]["event"], "execution_started");
    assert_eq!(events[1]["step"], "destroy");
    assert_eq!(events.last().unwrap()["status"], "destroyed");
    for _ in 0..4 {
        h.tick().await;
    }
    assert_eq!(h.executor.starts().len(), 2);
    assert_eq!(h.seq("demo").await, 2);
}

#[tokio::test]
async fn expiry_waits_for_the_whole_ttl_of_a_create_off_the_second() {
    let h = Harness::new();
    let _expiry = h.serve_background();
    h.clock.until_sleeping(1).await;
    // The check sleeps from 08:00:00; the create is at 08:00:00.5.
    h.clock.advance(Duration::from_millis(500));
    let result = h.ready("demo", json!({})).await;
    assert_eq!(result.expires_at, "2027-01-15T08:02:00.5Z");
    // The check runs at 08:00:30, 08:01:00, 08:01:30 and 08:02:00: all before
    // expires_at.
    // (the execution moved the clock too: build, apply)
    h.clock.advance(
        Duration::from_secs(1_800_000_030)
            .checked_sub(h.now())
            .unwrap(),
    );
    h.clock.until_sleeping(1).await;
    for _ in 0..3 {
        h.tick().await;
    }
    assert_eq!(h.now(), Duration::from_mins(30_000_002));
    assert_eq!(h.seq("demo").await, 1);
    assert_eq!(block(h.get("demo").await.unwrap()).status, Status::Ready);
    // The next check, at 08:02:30, admits the one down.
    h.tick().await;
    assert_eq!(
        h.executor.starts(),
        [("demo".into(), 1), ("demo".into(), 2)]
    );
}

#[tokio::test]
async fn a_converging_staging_expires_only_once_terminal() {
    let h = Harness::new();
    let _expiry = h.serve_background();
    let expires = h.now().as_secs() + TTL;
    h.create("demo", json!({})).await.unwrap();
    ticks_until(&h, expires + 2 * INTERVAL, "demo", 1).await;
    assert_eq!(h.executor.starts().len(), 1);
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
    h.tick().await;
    assert_eq!(
        h.executor.starts(),
        [("demo".into(), 1), ("demo".into(), 2)]
    );
}

#[tokio::test]
async fn an_automatic_destroy_that_fails_is_not_tried_again() {
    let h = Harness::new();
    let _expiry = h.serve_background();
    let expires = h.now().as_secs() + TTL;
    h.ready("demo", json!({})).await;
    h.docker.load("sidecar", "");
    h.docker
        .run("stray-sidecar", "demo", "test", "sidecar", "x", "sidecar");
    ticks_until(&h, expires, "demo", 1).await;
    failed_at_destroy(&h.run("demo", 2).await, "stray-sidecar");
    for _ in 0..4 {
        h.tick().await;
    }
    assert_eq!(h.executor.starts().len(), 2);
    let result = block(h.get("demo").await.unwrap());
    assert_eq!((result.seq, result.status), (2, Status::Failed));
}

#[tokio::test]
async fn an_explicit_destroy_that_failed_before_expiry_is_followed_by_one_automatic_down() {
    let h = Harness::new();
    let _expiry = h.serve_background();
    let expires = h.now().as_secs() + TTL;
    h.ready("demo", json!({})).await;
    h.docker.load("sidecar", "");
    h.docker
        .run("stray-sidecar", "demo", "test", "sidecar", "x", "sidecar");
    failed_at_destroy(&h.destroyed("demo").await, "stray-sidecar");
    h.docker.remove("stray-sidecar");
    ticks_until(&h, expires, "demo", 2).await;
    assert_eq!(h.executor.starts().len(), 3);
    assert_eq!(h.run("demo", 3).await.status, Status::Destroyed);
    for _ in 0..3 {
        h.tick().await;
    }
    assert_eq!(h.executor.starts().len(), 3);
}

#[tokio::test]
async fn a_tick_that_loses_the_generation_to_a_destroy_and_re_create_admits_nothing() {
    let h = Harness::new();
    let _expiry = h.serve_background();
    let expires = h.now().as_secs() + TTL;
    // Both expire together, so one tick reads both journals; it admits aa's
    // down first and is held in the start of aa's execution.
    h.create("aa", json!({})).await.unwrap();
    h.create("bb", json!({})).await.unwrap();
    h.run("aa", 1).await;
    h.run("bb", 1).await;
    let release = h.executor.hold("aa", 2);
    while h.now().as_secs() < expires {
        h.clock.until_sleeping(1).await;
        h.advance(INTERVAL);
    }
    h.executor.held.notified().await;

    // Meanwhile bb is destroyed explicitly and created again.
    let destroyed = h.destroyed("bb").await;
    assert_eq!((destroyed.seq, destroyed.status), (2, Status::Destroyed));
    let recreated = h.now().as_secs();
    h.ready("bb", json!({})).await;
    release.send(Ok(())).unwrap();
    h.clock.until_sleeping(1).await;

    assert_eq!(h.seq("aa").await, 2);
    let bb = block(h.get("bb").await.unwrap());
    assert_eq!((bb.seq, bb.status), (3, Status::Ready));
    let bb_starts: Vec<u64> = h
        .executor
        .starts()
        .into_iter()
        .filter(|(name, _)| name == "bb")
        .map(|(_, seq)| seq)
        .collect();
    assert_eq!(bb_starts, [1, 2, 3]);
    // The new bb stays ready until its own expires_at, then gets one down.
    ticks_until(&h, recreated + TTL, "bb", 3).await;
    assert_eq!(h.seq("bb").await, 4);
}

#[tokio::test]
async fn destroy_and_expiry_on_one_instance_leave_the_other_alone() {
    let docker = Arc::new(FakeDocker::default());
    let a = Harness::with("epic-a", docker.clone());
    let b = Harness::with("epic-b", docker.clone());
    a.ready("demo", json!({})).await;
    let b_ready = b.ready("demo", json!({})).await;
    let b_containers = docker.labelled("demo", "epic-b");
    assert_eq!(b_containers.len(), 3);
    let b_store = b.store.records();

    // An explicit destroy on a sees only a's containers.
    let result = a.destroyed("demo").await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(docker.labelled("demo", "epic-a"), [] as [String; 0]);
    assert_eq!(docker.labelled("demo", "epic-b"), b_containers);

    // So does a's expiry.
    let _expiry = a.serve_background();
    let expires = a.now().as_secs() + TTL;
    a.ready("demo", json!({})).await;
    ticks_until(&a, expires, "demo", 3).await;
    let result = a.run("demo", 4).await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(docker.labelled("demo", "epic-a"), [] as [String; 0]);

    assert_eq!(docker.labelled("demo", "epic-b"), b_containers);
    assert_eq!(b.store.records(), b_store);
    assert_eq!(block(b.get("demo").await.unwrap()).status, Status::Ready);
    let listed = b.list().await.unwrap();
    assert_eq!(listed["stagings"][0]["name"], "demo");
    for (svc, url) in &b_ready.urls {
        let page = b.targets.get(url).await.unwrap();
        let sha = &b_ready.composition[svc].sha;
        assert!(page.body.contains(sha.as_str()), "{svc}: {}", page.body);
    }
}
