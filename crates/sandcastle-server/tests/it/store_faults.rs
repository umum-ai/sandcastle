//! A fault of the Store inside a staging's run (an error, no answer) ends
//! the execution as a crash, the seq still converging, and the next start
//! goes on from what the Store and the registry hold. Held at every call a
//! run makes to the Store, each failing once: not made, and, for a write,
//! also made with its answer lost.

use crate::common;

use std::sync::Arc;

use common::{Harness, PushError, Watched, assets_config, block, trust_stack};
use sandcastle_core::{
    ops::LEASE_RENEW,
    staging::{ResultBlock, Status},
};
use serde_json::{Value, json};

/// The execution of the latest start of `demo`, run to its end: its error.
async fn run(h: &Harness, seq: u64) -> Option<String> {
    let id = h.executor.last("demo");
    let result = h.converge_as(&id).run("demo", seq).await;
    h.executor.kill(&id);
    result.err().map(|e| format!("{e:#}"))
}

async fn pass(h: &Harness) {
    sandcastle_server::reconcile(&h.ops).await;
}

/// The replays among the bundles the log of `seq` says were applied.
async fn replays(h: &Harness, seq: u64) -> Vec<bool> {
    let logs = h.logs("demo", seq).await.unwrap();
    let events = logs["events"].as_array().unwrap().iter();
    let applied = events.filter(|e| e["event"] == "apply_bundle");
    applied.map(|e| e["replay"].as_bool().unwrap()).collect()
}

/// Runs the latest start of `demo`, launched for `seq`, in a harness
/// `prepare` makes anew for each call that run makes to the Store (`part`:
/// from the first that begins with the one, before the next that begins
/// with the other, `""` for all) and each way it fails there. The start ends as a crash on that fault; a pass
/// launches the next one, once, unless the record says the seq ended, and
/// the latest seq ends `end`, a bundle left pending applied again. Then
/// `holds` judges what both starts did.
async fn at_every_call(
    prepare: impl AsyncFn() -> Harness,
    seq: u64,
    part: [&str; 2],
    end: Status,
    holds: impl Fn(&Harness, &str),
) {
    let watch = |h: &Harness, fault| {
        let calls = Vec::new();
        *h.store.watched.lock().unwrap() = Some(Watched { calls, fault });
    };
    let h = prepare().await;
    watch(&h, None);
    assert_eq!(run(&h, seq).await, None);
    let calls = h.store.watched.lock().unwrap().take().unwrap().calls;
    let first = |from: usize, call: &str| {
        let found = calls[from..].iter().position(|c| c.starts_with(call));
        from + found.unwrap_or_else(|| panic!("no call {call}: {calls:#?}"))
    };
    let from = first(0, part[0]);
    let to = match part[1] {
        "" => calls.len(),
        to => first(from, to),
    };
    for (n, call) in calls.iter().enumerate().take(to).skip(from) {
        for done in [false, true] {
            if done && !call.starts_with("put") {
                continue;
            }
            let at = format!("call {n}, {call}, done: {done}");
            let h = prepare().await;
            watch(&h, Some((n, done)));
            let error = run(&h, seq).await.unwrap_or_else(|| panic!("{at}: ran on"));
            assert!(error.contains("connection reset by peer"), "{at}: {error}");
            *h.store.watched.lock().unwrap() = None;
            let left: Value =
                serde_json::from_slice(&h.store.dump()["journal/demo"].value).unwrap();
            let (latest, starts) = (
                left["result"]["seq"].as_u64().unwrap(),
                h.executor.starts().len(),
            );
            let applied = replays(&h, latest).await.len();
            pass(&h).await;
            let started = h.executor.starts().split_off(starts);
            if left["result"]["status"] == "converging" {
                assert_eq!(started, [("demo".into(), latest)], "{at}");
                assert_eq!(run(&h, latest).await, None, "{at}");
                if let Some(replay) = replays(&h, latest).await.get(applied) {
                    assert_eq!(*replay, !left["pending"].is_null(), "{at}");
                }
            } else {
                assert_eq!(started, [], "{at}");
                assert_eq!(left["lease"], Value::Null, "{at}");
            }
            let result = block(h.get("demo").await.unwrap());
            assert_eq!(result.status, end, "{at}: {:?}", result.error);
            holds(&h, &at);
        }
    }
}

#[tokio::test]
async fn a_create_builds_nothing_twice_and_applies_its_pending_bundle_again() {
    let prepare = async || {
        let h = Harness::new();
        h.create("demo", json!({})).await.unwrap();
        h
    };
    at_every_call(prepare, 1, ["", ""], Status::Ready, |h, at| {
        assert_eq!(h.builder.builds.lock().unwrap().len(), 2, "{at}");
    })
    .await;
}

/// The push's answer is lost too, so the registry is asked for the tag.
#[tokio::test]
async fn an_asset_bundle_that_was_pushed_is_found_by_its_tag_and_never_pushed_again() {
    let prepare = async || {
        let config = assets_config("{STAGING: everyone}");
        let h = Harness::with_config("test", Arc::default(), &config);
        *h.registry.push_error.lock().unwrap() = Some(PushError::Lost);
        h.create("demo", json!({})).await.unwrap();
        h
    };
    at_every_call(
        prepare,
        1,
        ["get reclaim", "put bundles/"],
        Status::Ready,
        |h, at| {
            assert_eq!(h.registry.pushes.lock().unwrap().len(), 1, "{at}");
        },
    )
    .await;
}

#[tokio::test]
async fn a_replay_of_a_dead_starts_bundle_is_replayed_again() {
    let prepare = async || {
        let h = Harness::new();
        h.create("demo", json!({})).await.unwrap();
        h.crash_at("mid-apply", "demo", 1).await;
        pass(&h).await;
        h
    };
    at_every_call(prepare, 1, ["", "put logs/"], Status::Ready, |h, at| {
        assert_eq!(h.builder.builds.lock().unwrap().len(), 2, "{at}");
    })
    .await;
}

#[tokio::test]
async fn a_destroy_ends_destroyed_and_leaves_nothing() {
    let prepare = async || {
        let h = Harness::new();
        h.ready("demo", json!({})).await;
        h.destroy("demo").await.unwrap();
        h
    };
    at_every_call(prepare, 2, ["", ""], Status::Destroyed, |h, at| {
        assert!(h.docker.all().is_empty(), "{at}");
        assert!(h.iac.locks.lock().unwrap().is_empty(), "{at}");
    })
    .await;
}

/// The execution of seq 1 finds seq 2 admitted and moves on to it.
#[tokio::test]
async fn a_superseded_seq_is_never_opened_again() {
    let prepare = async || {
        let h = Harness::new();
        h.create("demo", json!({})).await.unwrap();
        h.create("demo", json!({"web": "feature"})).await.unwrap();
        h
    };
    at_every_call(prepare, 1, ["", "get trust/"], Status::Ready, |h, at| {
        let web = |a: &common::Applied| a.request.inputs.refs["web"].clone();
        let webs: Vec<_> = h.iac.applies.lock().unwrap().iter().map(web).collect();
        assert!(
            webs.iter().all(|w| *w == common::sha("web-feature")),
            "{at}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_seq_that_waits_for_approval_goes_on_waiting() {
    let prepare = async || {
        let h = Harness::new();
        h.change_stack("infra-untrusted");
        h.create("demo", json!({})).await.unwrap();
        h
    };
    let nothing = |h: &Harness, at: &str| {
        assert!(h.builder.builds.lock().unwrap().is_empty(), "{at}");
    };
    at_every_call(prepare, 1, ["", ""], Status::AwaitingApproval, nothing).await;
}

/// A record that can never be read: each of the three starts ends on it.
#[tokio::test]
async fn the_failure_after_the_last_start_names_the_fault_it_ended_on() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.store.fail(|key| key.starts_with("trust/"));
    for start in 1..=3 {
        assert_eq!(h.executor.starts().len(), start);
        assert!(
            run(&h, 1)
                .await
                .unwrap()
                .contains("the Store failed: store: trust/")
        );
        pass(&h).await;
    }
    assert_eq!(h.executor.starts().len(), 3);
    let result = block(h.get("demo").await.unwrap());
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "start");
    for part in [
        "starts 1 to 3",
        "the Store (store: trust/",
        ": unreachable)",
    ] {
        assert!(error.message.contains(part), "{}", error.message);
    }
}

#[tokio::test]
async fn a_failure_whose_output_cannot_be_kept_still_fails_the_seq() {
    let h = Harness::new();
    *h.builder.fail.lock().unwrap() = Some("no such stage".into());
    h.create("demo", json!({})).await.unwrap();
    h.store.fail(|key| key.starts_with("logs/"));
    assert_eq!(run(&h, 1).await, None);
    let error = block(h.get("demo").await.unwrap()).error.unwrap();
    assert_eq!((error.step.as_str(), error.links.len()), ("build", 0));
    assert!(error.excerpt.contains("no such stage"), "{error:?}");
}

/// Runs the latest start of `demo`, the Store as the test made it fail: the
/// start ends the seq, and the next pass starts nothing.
async fn ends_for_good(h: &Harness, seq: u64) -> ResultBlock {
    assert_eq!(run(h, seq).await, None);
    h.store.heal();
    let starts = h.executor.starts().len();
    pass(h).await;
    assert_eq!(h.executor.starts().len(), starts);
    block(h.get("demo").await.unwrap())
}

#[tokio::test]
async fn a_failed_migration_whose_output_cannot_be_kept_fails_with_its_exit_code() {
    let h = Harness::new();
    let failing = (
        "sandcastle_test_demo_hello_migrate".into(),
        (3, "relation exists".into()),
    );
    h.jobs.outputs.lock().unwrap().extend([failing]);
    h.create("demo", json!({})).await.unwrap();
    // the builds' and the apply's outputs are kept before it
    let jobs = h.jobs.clone();
    let migrated = move || !jobs.runs.lock().unwrap().is_empty();
    (h.store).fail(move |key| key.starts_with("logs/") && migrated());
    let result = ends_for_good(&h, 1).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!((error.step.as_str(), error.links.len()), ("migrate", 0));
    assert!(error.message.contains("exited with code 3"), "{error:?}");
    assert!(error.excerpt.contains("relation exists"), "{error:?}");
}

#[tokio::test]
async fn a_failed_destroy_whose_output_cannot_be_kept_ends_by_what_remains() {
    for remains in [false, true] {
        let h = Harness::new();
        h.ready("demo", json!({})).await;
        *h.iac.destroy_fails.lock().unwrap() = Some("Error: timeout".into());
        if remains {
            h.docker.load("sidecar", "");
            (h.docker).run("stray", "demo", "test", "sidecar", "x", "sidecar");
        }
        h.destroy("demo").await.unwrap();
        h.store.fail(|key| key.starts_with("logs/"));
        let result = ends_for_good(&h, 2).await;
        if !remains {
            assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
            continue;
        }
        assert_eq!(result.status, Status::Failed);
        let error = result.error.unwrap();
        assert_eq!((error.step.as_str(), error.links.len()), ("destroy", 0));
        assert!(error.message.contains("stray"), "{error:?}");
        assert!(error.excerpt.contains("Error: timeout"), "{error:?}");
    }
}

/// The lease is free between the wait a run writes and the lease it takes
/// again as the approval is there already; a renewal due in between finds
/// none, and the run goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_renewal_that_finds_the_lease_free_for_a_moment_ends_no_run() {
    let h = Harness::new();
    let commit = h.change_stack("infra-untrusted");
    h.create("demo", json!({})).await.unwrap();
    let ended = |value: &[u8]| String::from_utf8_lossy(value).contains("\"finished\"");
    let release = (h.store).hold(move |key, value| key == "events/demo/1" && ended(value));
    let mut converge = h.converge_as(&h.executor.last("demo"));
    converge.renews = true;
    let running = tokio::spawn(async move { converge.run("demo", 1).await });
    h.store.entered.notified().await;
    trust_stack(&*h.store, &h.github, &h.settings, &h.config, &commit);
    *h.store.watched.lock().unwrap() = Some(Watched::default());
    h.clock.until_sleeping(1).await;
    h.clock.advance(LEASE_RENEW);
    let read = || !(h.store.watched.lock().unwrap().as_ref().unwrap().calls).is_empty();
    while !read() {
        tokio::task::yield_now().await;
    }
    release.send(()).unwrap();
    let result = running.await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
}
