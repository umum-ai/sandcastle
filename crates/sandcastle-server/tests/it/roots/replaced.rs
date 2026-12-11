//! An execution counted dead while its tool still runs: a pass replaced its
//! run's record or ended it, and once the tool returns the execution writes
//! nothing more and begins no other root.

use std::sync::Arc;

use sandcastle_core::store::Store as _;

use crate::common::{
    root_plans::FakePlans,
    roots_world::{PLATFORM, RootsWorld},
};

use super::*;

use applying::{applies, apply_start, planned, rest_apply};
use planning::{APPROVER, NET_DNS, approved, starts};

/// Every record of the Store with its generation.
pub fn written(w: &RootsWorld) -> Vec<(String, u64)> {
    let keys = w.h.store.list("").unwrap().into_iter();
    keys.map(|k| {
        let generation = w.h.store.get(&k).unwrap().unwrap().generation;
        (k, generation)
    })
    .collect()
}

/// Runs `run` until its first root's tool is held, has `id` killed and a
/// pass see it, then lets the tool return: nothing is written after. What
/// the run returned.
async fn returned_late<T: Send + 'static>(
    w: &RootsWorld,
    plans: &Arc<FakePlans>,
    id: &str,
    run: impl Future<Output = T> + Send + 'static,
) -> T {
    let release = plans.hold();
    let running = tokio::spawn(run);
    plans.held.notified().await;
    w.h.executor.kill(id);
    w.pass().await;
    let before = written(w);
    release.send(()).unwrap();
    let returned = running.await.unwrap();
    assert_eq!(written(w), before);
    returned
}

#[tokio::test]
async fn a_plan_run_replaced_while_its_tool_ran_writes_nothing() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (_, _, start) = approved(&mut w, NET_DNS.name).await;
    let run = w.f.root_run(&w.h, &start, PLATFORM, &plans);
    let set = start.run.clone();
    let late = returned_late(&w, &plans, &start.id, async move { run.run(&set).await }).await;
    assert_eq!(late.unwrap(), None);
    assert_eq!(starts(&w).len(), 2, "its successor");
    assert_eq!(plans.planned().len(), 1, "no other root is planned");
}

#[tokio::test]
async fn an_apply_run_ended_while_its_tool_ran_writes_nothing() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (_, set) = planned(&mut w, NET_DNS.name, &plans).await;
    assert_eq!(rest_apply(&w, APPROVER, &set).await.0, 200);
    w.pass().await;
    let start = apply_start(&w, &set);
    let run = w.f.root_run(&w.h, &start, PLATFORM, &plans);
    let late = returned_late(&w, &plans, &start.id, async move { run.apply(&set).await }).await;
    assert!(!late.unwrap());
    assert_eq!(applies(&w).len(), 1);
    assert_eq!(plans.applies().len(), 1, "no other root is applied");
}

#[tokio::test]
async fn a_drift_run_ended_while_its_tool_ran_writes_nothing() {
    let w = RootsWorld::new(&[]).await;
    let plans = FakePlans::new();
    w.pass().await;
    let start = drift_plan::drifts(&w).pop().unwrap();
    let run = w.f.drift_run(&w.h, &start, &plans);
    let id = start.run.clone();
    let late = returned_late(&w, &plans, &start.id, async move { run.run(&id).await }).await;
    assert!(!late.unwrap());
    assert_eq!(
        plans.drifts.lock().unwrap().len(),
        1,
        "no other root is planned"
    );
}
