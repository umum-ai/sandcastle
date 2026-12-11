//! The check of an execution that the registry holds an asset bundle
//! (`docs/builds.md`, "The registry's check"): a passing fault is asked
//! again at growing pauses for three minutes, an answer that settles it is
//! acted on at once, a reclamation is waited out beside that time, and
//! nobody but the execution repeats.

use crate::common;

use std::{collections::BTreeMap, sync::Arc};

use common::{Call, FakeDocker, Fault, Harness, REGISTRY, Trap, assets_config};
use sandcastle_core::{
    builds::Entry,
    staging::{ResultBlock, Status},
};
use serde_json::json;

mod reclaimed;
mod waiters;

/// The same artifact whatever the staging's name or seq.
const FIXED: &str = "{STAGING: everyone}";

/// When the attempts of a check of a registry that never answers begin and
/// are dropped, and when those of one that answers a fault at once begin.
const SILENT: [(u64, u64); 5] = [(0, 20), (25, 45), (55, 75), (95, 115), (155, 175)];
const FAULTY: [u64; 6] = [0, 5, 15, 35, 75, 155];

/// The faults that may pass.
const PASSING: [Fault; 7] = [
    Fault::Silent,
    Fault::Refused,
    Fault::Reset,
    Fault::Status(503),
    Fault::Status(500),
    Fault::Status(429),
    Fault::Status(408),
];

fn harness() -> Harness {
    Harness::with_config("test", Arc::<FakeDocker>::default(), &assets_config(FIXED))
}

/// When the checks from the `n`th on began, in seconds since that one.
fn began(h: &Harness, n: usize) -> Vec<u64> {
    let times = h.registry.checks.times(n).into_iter();
    times.map(|(began, _)| began).collect()
}

/// The builds of `site` submitted, and the pushes: how many.
fn made(h: &Harness) -> (usize, usize) {
    let builds = h.builder.builds.lock().unwrap().clone();
    let sites = builds.iter().filter(|b| b.request.target.is_some());
    (sites.count(), h.registry.pushes.lock().unwrap().len())
}

/// The build index: its entries by key.
fn index(h: &Harness) -> BTreeMap<String, Entry> {
    let records = h.store.dump().into_iter();
    let entries = records.filter(|(k, _)| k.starts_with("builds/"));
    entries
        .map(|(k, v)| (k, serde_json::from_slice(&v.value).unwrap()))
        .collect()
}

/// `aa`'s bundle, whole reference.
fn reference(digest: &str) -> String {
    format!("{REGISTRY}/sandcastle/test-i/aa-1@{digest}")
}

/// The digest of the bundle the one push left in `aa`'s repository.
fn pushed(h: &Harness) -> String {
    let repo = h.registry.repo("aa-1");
    repo.manifests.keys().next().unwrap().clone()
}

/// The create of `aa`, run to its end on a moving clock.
async fn create(h: &Harness) -> ResultBlock {
    h.create("aa", json!({})).await.unwrap();
    Box::pin(h.driven(h.run("aa", 1))).await
}

/// Moves the clock until `n` checks came and the run sleeps after the last
/// (its fault came at once).
async fn until_paused(h: &Harness, n: usize) {
    loop {
        h.clock.until_sleeping(1).await;
        if h.registry.checks.count() >= n {
            return;
        }
        h.advance(1);
    }
}

/// The check failed `result` at `build`: what its message says.
fn failed(result: ResultBlock, digest: &str) -> String {
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "build");
    let checking = format!("checking {} in the registry", reference(digest));
    let silent = format!("checking {}: the registry gave", reference(digest));
    let named = error.message.contains(&checking) || error.message.contains(&silent);
    assert!(named, "{}", error.message);
    error.message
}

#[tokio::test]
async fn a_fault_after_the_push_is_asked_again_and_the_create_is_ready() {
    for fault in PASSING {
        let h = harness();
        h.registry.checks.meet(&[fault]);
        let result = create(&h).await;
        assert_eq!(
            result.status,
            Status::Ready,
            "{fault:?}: {:?}",
            result.error
        );
        assert_eq!(h.registry.checks.count(), 2, "{fault:?}");
        assert_eq!(made(&h), (1, 1), "{fault:?}");
    }
}

#[tokio::test]
async fn a_fault_at_a_reuse_is_asked_again_and_the_update_is_ready() {
    for fault in PASSING {
        let h = harness();
        h.ready("aa", json!({})).await;
        h.registry.checks.meet(&[fault]);
        h.create("aa", json!({})).await.unwrap();
        let result = Box::pin(h.driven(h.run("aa", 2))).await;
        assert_eq!(
            result.status,
            Status::Ready,
            "{fault:?}: {:?}",
            result.error
        );
        assert!(!result.builds["site"].built, "{fault:?}");
        assert_eq!(h.registry.checks.count(), 3, "{fault:?}");
        assert_eq!(made(&h), (1, 1), "{fault:?}");
    }
}

#[tokio::test]
async fn a_fault_before_a_dead_starts_bundle_is_replayed_is_asked_again_and_the_replay_is_ready() {
    for fault in PASSING {
        let h = harness();
        h.create("aa", json!({})).await.unwrap();
        h.crash_at("after-pending", "aa", 1).await;
        sandcastle_server::reconcile(&h.ops).await;
        h.registry.checks.meet(&[fault]);
        let result = Box::pin(h.driven(h.run("aa", 1))).await;
        assert_eq!(
            result.status,
            Status::Ready,
            "{fault:?}: {:?}",
            result.error
        );
        assert_eq!(h.registry.checks.count(), 3, "{fault:?}");
        assert_eq!(made(&h), (1, 1), "{fault:?}");
    }
}

/// Each attempt is dropped at 20 s; the pauses grow from 5 s; none begins
/// past 3 minutes. The bundle is not taken as absent: built and pushed
/// once, its claim kept.
#[tokio::test]
async fn a_registry_that_never_answers_fails_the_build_once_its_three_minutes_are_used_up() {
    let h = harness();
    h.registry.checks.always(Fault::Silent);
    let message = failed(create(&h).await, &pushed(&h));
    assert!(message.contains("no answer within 20s"), "{message}");
    assert_eq!(h.registry.checks.times(0), SILENT);
    assert_eq!(made(&h), (1, 1));
    let index = index(&h);
    let claimed = index.values().any(|e| {
        matches!(e, Entry::Claimed { output, .. } if *output == sandcastle_core::config::Output::Assets)
    });
    assert!(claimed, "{index:#?}");
}

#[tokio::test]
async fn a_registry_that_goes_on_failing_fails_the_build_naming_the_last_answer() {
    let h = harness();
    h.registry.checks.meet(&[Fault::Silent, Fault::Reset]);
    h.registry.checks.always(Fault::Status(503));
    let message = failed(create(&h).await, &pushed(&h));
    assert!(message.contains("answered 503"), "{message}");
    assert!(!message.contains("no answer"), "{message}");
    assert_eq!(made(&h), (1, 1));

    let h = harness();
    h.registry.checks.always(Fault::Status(503));
    failed(create(&h).await, &pushed(&h));
    assert_eq!(began(&h, 0), FAULTY);
}

#[tokio::test]
async fn an_answer_just_before_20_seconds_is_taken() {
    let h = harness();
    let late = std::time::Duration::from_secs(19);
    h.registry.trap(Call::Contains, Trap::Delay(late));
    let result = create(&h).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(h.registry.checks.times(0), [(0, 19)]);
}

#[tokio::test]
async fn a_refusal_fails_the_build_at_once() {
    for status in [400, 401, 403, 404, 422] {
        let h = harness();
        h.registry.checks.meet(&[Fault::Status(status)]);
        h.create("aa", json!({})).await.unwrap();
        // not driven: it waits for nothing
        let message = failed(h.run("aa", 1).await, &pushed(&h));
        assert!(message.contains(&format!("answered {status}")), "{message}");
        assert_eq!(h.registry.checks.count(), 1, "{status}");
        assert_eq!(made(&h), (1, 1), "{status}");
        let index = index(&h);
        let claimed = index.values().any(|e| matches!(e, Entry::Claimed { .. }));
        assert!(claimed, "{status}: {index:#?}");
    }
}

/// A bundle found absent (removed meanwhile) is pushed again, and the check
/// of what was pushed anew is another, with pauses of its own.
#[tokio::test]
async fn a_bundle_absent_after_a_fault_is_pushed_again_and_checked_anew() {
    let h = harness();
    h.registry.checks.meet(&[Fault::Status(503); 5]);
    h.create("aa", json!({})).await.unwrap();
    let (_, run) = h.spawn_run("aa", 1);
    until_paused(&h, 5).await;
    let digest = pushed(&h);
    h.registry.change("aa-1", |r| r.manifests.remove(&digest));
    let absent = h.registry.pause(Call::Contains);
    h.advance(80);
    h.registry.trapped.notified().await;
    h.registry.checks.meet(&[Fault::Status(503)]);
    absent.send(()).unwrap();
    let result = h.driven(run).await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    // the fault of the second check is its first: 5 s, not 160
    let began = began(&h, 5);
    assert_eq!((began.len(), began[2] - began[1]), (3, 5), "{began:?}");
    assert_eq!(made(&h), (1, 2));
}
