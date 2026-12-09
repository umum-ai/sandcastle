//! The recovery of a dead root run (docs/root-runs.md#a-dead-root-run): a
//! run stopped before it saved its plan set is started again by a later
//! pass, as an attempt of its own, at most three starts in all; one stopped
//! after is published with no other start; after the last start its roots
//! read failed, until an approval again or a push.

use std::sync::Arc;

use sandcastle_core::store::Store as _;

use crate::common::{
    root_plans::{FakePlans, RootStart},
    roots_world::{PLATFORM, RootsWorld},
};

use super::*;

use applying::{apply_start, rest_apply, run_apply};
use holding::{NET, passes};
use planning::{APPROVER, approve, approved, published, starts};
use status::status;

/// Runs `start` on `plans` until the fault point `point`, then kills its
/// execution: the run stops there, as a dead process does.
async fn stopped_at(
    w: &RootsWorld,
    start: &RootStart,
    plans: &Arc<FakePlans>,
    point: &'static str,
) {
    let reached = w.h.faults.arm(point);
    let running = {
        let run = w.f.root_run(&w.h, start, PLATFORM, plans);
        let id = start.run.clone();
        tokio::spawn(async move { run.run(&id).await })
    };
    reached.await.unwrap();
    w.h.executor.kill(&start.id);
    running.abort();
}

#[tokio::test]
async fn a_dead_plan_run_starts_again() {
    let mut w = RootsWorld::new(&[NET], false).await;
    let plans = FakePlans::new();
    let (n, _, first) = approved(&mut w, NET.name).await;
    stopped_at(&w, &first, &plans, "before-plan-set-save").await;
    w.pass().await;
    let all = starts(&w);
    assert_eq!(all.len(), 2, "{all:#?}");
    let again = all.last().unwrap();
    assert_eq!(again.run, first.run);
    assert_ne!(again.key, first.key);
    // the first start, alive late, takes nothing
    let late = w.f.root_run(&w.h, &first, PLATFORM, &plans);
    assert_eq!(late.run(&first.run).await.unwrap(), None);
    let saved = planning::run(&w, again, &plans).await;
    assert_eq!(saved.as_deref(), Some(first.run.as_str()));
    let body = published(&w, n).await;
    assert!(applying::offered(&body).contains(&first.run), "{body}");
}

#[tokio::test]
async fn a_saved_set_is_published() {
    let mut w = RootsWorld::new(&[NET], false).await;
    let plans = FakePlans::new();
    let (n, _, first) = approved(&mut w, NET.name).await;
    stopped_at(&w, &first, &plans, "after-plan-set-save").await;
    let body = published(&w, n).await;
    assert!(applying::offered(&body).contains(&first.run), "{body}");
    passes(&w, 2).await;
    assert_eq!(starts(&w).len(), 1);
}

#[tokio::test]
async fn a_set_holds_one_attempts_plans() {
    let mut w = RootsWorld::new(&[NET], false).await;
    let plans = FakePlans::new();
    let (n, _, first) = approved(&mut w, NET.name).await;
    *plans.providers.lock().unwrap() = "of the first attempt".into();
    stopped_at(&w, &first, &plans, "before-plan-set-save").await;
    w.pass().await;
    let again = starts(&w).last().unwrap().clone();
    *plans.providers.lock().unwrap() = "of the second attempt".into();
    planning::run(&w, &again, &plans).await.unwrap();
    let body = published(&w, n).await;
    let set = applying::offered(&body).last().unwrap().clone();
    let saved = sandcastle_core::roots::run_read(&*w.h.store, &set)
        .unwrap()
        .unwrap()
        .1;
    assert_eq!(saved.attempt, 2);
    let key = sandcastle_core::roots::plan_key(&set, 2, "network");
    let second = w.h.store.get(&key).unwrap().unwrap().value;
    let key = sandcastle_core::roots::plan_key(&set, 1, "network");
    let first_plan = w.h.store.get(&key).unwrap().unwrap().value;
    assert_ne!(first_plan, second);
    let (code, applied) = rest_apply(&w, APPROVER, &set).await;
    assert_eq!(code, 200, "{applied}");
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    let [applied] = plans.applies().try_into().unwrap();
    assert_eq!(applied.plan, second);
    assert_eq!(
        applied.lock.as_deref(),
        Some("providers of the second attempt\n")
    );
}

/// The world with PR `n` of [`NET`] approved and its root run stopped
/// before it saved its set on each of its three starts: the world, `n`
/// and the plans.
async fn given_up() -> (RootsWorld, u64, Arc<FakePlans>) {
    let mut w = RootsWorld::new(&[NET], false).await;
    let plans = FakePlans::new();
    let (n, _, first) = approved(&mut w, NET.name).await;
    let mut start = first;
    for _ in 0..3 {
        stopped_at(&w, &start, &plans, "before-plan-set-save").await;
        w.pass().await;
        start = starts(&w).last().unwrap().clone();
    }
    (w, n, plans)
}

#[tokio::test]
async fn a_plan_run_gives_up_after_three_starts() {
    let (w, n, _) = given_up().await;
    assert_eq!(starts(&w).len(), 3);
    passes(&w, 2).await;
    assert_eq!(starts(&w).len(), 3);
    let body = w.reply(n).await;
    assert!(
        body.contains("`network`: **plan failed**: its root run died before it saved"),
        "{body}"
    );
    let (code, st) = status(&w, APPROVER, n).await;
    assert_eq!(code, 200, "{st}");
    let network = holding::root_of(&st, "network");
    assert_eq!(network["state"], "failed", "{st}");
    assert!(
        network["cause"]
            .as_str()
            .unwrap()
            .contains("on each of its 3 starts"),
        "{st}"
    );
}

#[tokio::test]
async fn a_failed_plan_run_starts_afresh() {
    // an approval of the current id again
    let (mut w, n, plans) = given_up().await;
    approve(&mut w, n).await;
    w.pass().await;
    assert_eq!(starts(&w).len(), 4);
    let start = starts(&w).last().unwrap().clone();
    assert!(planning::run(&w, &start, &plans).await.is_some());
    let body = published(&w, n).await;
    assert!(!body.contains("plan failed"), "{body}");
    assert_eq!(applying::offered(&body), [start.run]);

    // a push: a new id, a new run
    let (mut w, n, _) = given_up().await;
    let old = w.id(n);
    w.push_delivered(n).await;
    assert_ne!(w.id(n), old);
    approve(&mut w, n).await;
    w.pass().await;
    assert_eq!(starts(&w).len(), 4);
    assert!(!w.reply(n).await.contains("plan failed"));
}
