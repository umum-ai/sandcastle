//! A fault of the Store in a drift run (engineering/roots.md#drift), which no pass
//! starts again: it asks again itself, and each root shows what its one plan
//! gave; the Store down for longer ends it as the death of its process does,
//! what it kept staying. Held at every call the run makes to the Store.

use std::sync::Arc;

use sandcastle_core::roots::{DriftState, drift_read};

use crate::common::{
    Watched,
    root_plans::{DriftStart, FakePlans},
    roots_world::{PLATFORM, RootsWorld},
};

use applying::AGENT;
use drift_plan::{drifts, plan_now, rest};
use replaced::written;
use store_faults::{
    at_every_call, at_every_call_after_a_long_fault, down_from, paused, watch, watched,
};

use super::*;

/// The repository of the root `edge`.
const SECOND: &str = "demo-second/hello";

/// The calls of a drift run that each must fail once.
const REACHES: [&str; 4] = [
    "get roots/run/drift-run",
    // the lease and the end
    "put roots/run/drift-run",
    "get config/",
    "put roots/run/drift-plans/",
];

/// The day's drift plan due: `network` drifted, the plan of `dns` fails.
async fn due() -> (RootsWorld, (DriftStart, Arc<FakePlans>)) {
    let w = RootsWorld::new(&[]).await;
    let plans = FakePlans::new();
    plans.drifted.lock().unwrap().push("roots/network".into());
    plans.fails.lock().unwrap().push("roots/dns".into());
    w.pass().await;
    let [start] = drifts(&w).try_into().unwrap();
    (w, (start, plans))
}

/// The state of each root, as the repositories' drift records it.
fn found(w: &RootsWorld) -> Vec<(String, DriftState)> {
    let drift = [SECOND, PLATFORM].map(|repo| drift_read(&*w.h.store, repo).unwrap().1);
    let plans = drift.into_iter().flat_map(|d| d.plans);
    plans.map(|(root, found)| (root, found.state)).collect()
}

/// `root`'s state and output, as the link of the drift plan `run` reads it.
async fn read(w: &RootsWorld, run: &str, root: &str) -> (String, String) {
    let (code, output) = rest(w, "GET", Some(AGENT), &format!("/{run}/{root}")).await;
    assert_eq!(code, 200, "{root}: {output}");
    let text = |key: &str| output[key].as_str().unwrap().to_owned();
    (text("state"), text("output"))
}

/// What a drift run the Store failed at `at` leaves: what it leaves without
/// the fault.
async fn ends_as_without(
    w: &mut RootsWorld,
    (start, plans): &(DriftStart, Arc<FakePlans>),
    ran: Result<bool, String>,
    at: &str,
) {
    assert_eq!(ran, Ok(true), "{at}");
    w.pass().await;
    let each = [
        ("edge", DriftState::Clear, "clear", ": No changes."),
        ("app", DriftState::Clear, "clear", ": No changes."),
        ("dns", DriftState::Failed, "failed", "no credentials"),
        ("network", DriftState::Drifted, "drifted", ", 1 to change,"),
    ];
    assert_eq!(
        found(w),
        each.map(|(root, state, ..)| (root.into(), state)),
        "{at}"
    );
    for (root, _, state, says) in each {
        let (read, output) = read(w, &start.run, root).await;
        assert!(
            read == state && output.contains(says),
            "{at}: {root}: {output}"
        );
    }
    let planned = plans.drifts.lock().unwrap().clone();
    let mut planned: Vec<_> = planned.iter().map(|p| &*p.request.root).collect();
    planned.sort_unstable();
    assert_eq!(planned, ["app", "dns", "edge", "network"], "{at}");
    w.pass().await;
    assert_eq!(drifts(w).len(), 1, "{at}");
}

#[tokio::test]
async fn a_drift_run_waits_a_fault_of_the_store_out_at_every_call() {
    // where a lease is renewed the run writes a record of its start too
    let reaches = [&REACHES[..], &["put roots/run/starts/"]].concat();
    let run = async |w: &RootsWorld, (start, plans): &(DriftStart, Arc<FakePlans>)| {
        let mut run = w.f.drift_run(&w.h, start, plans);
        run.me.renews = true;
        let ran = paused(w, Box::pin(run.run(&start.run)), async || {}).await;
        w.h.executor.kill(&start.id);
        ran.map_err(|e| e.to_string())
    };
    at_every_call((&reaches, None), due, run, ends_as_without).await;
}

#[tokio::test]
async fn each_call_of_a_drift_run_has_its_own_time_to_be_asked_again() {
    let run = async |w: &RootsWorld, (start, plans): &(DriftStart, Arc<FakePlans>)| {
        let mut run = w.f.drift_run(&w.h, start, plans);
        run.me.renews = true;
        let ran = w.h.driven(Box::pin(run.run(&start.run))).await;
        w.h.executor.kill(&start.id);
        ran.map_err(|e| e.to_string())
    };
    at_every_call_after_a_long_fault(due, run, ends_as_without).await;
}

#[tokio::test]
async fn a_drift_run_a_pass_ends_while_it_asks_again_plans_and_writes_nothing_more() {
    let did = |w: &RootsWorld, plans: &FakePlans| (written(w), plans.drifts.lock().unwrap().len());
    let run = async |w: &RootsWorld, (start, plans): &(DriftStart, Arc<FakePlans>)| {
        let run = w.f.drift_run(&w.h, start, plans);
        let mut before = None;
        let end = async || {
            w.h.executor.kill(&start.id);
            w.pass().await;
            before = Some(did(w, plans));
        };
        paused(w, Box::pin(run.run(&start.run)), end).await.unwrap();
        before
    };
    at_every_call(
        (&REACHES, None),
        due,
        run,
        async |w, (_, plans), before, at| {
            assert_eq!(Some(did(w, plans)), before, "{at}");
        },
    )
    .await;
}

/// The Store fails the pass that ends the run too, as it writes why the root
/// has no output: the place of that output is still free once the run goes on.
#[tokio::test]
async fn a_drift_run_a_pass_ended_keeps_no_output_the_store_failed_before() {
    let (w, (start, plans)) = due().await;
    let run = w.f.drift_run(&w.h, &start, &plans);
    let output = ("put roots/run/drift-plans/".to_owned(), false);
    *w.h.store.watched.lock().unwrap() = Some(Watched {
        faults: [output.clone(), output].into(),
        ..Watched::default()
    });
    let mut before = None;
    let end = async || {
        w.h.executor.kill(&start.id);
        w.pass().await;
        before = Some(written(&w));
    };
    let ran = paused(&w, Box::pin(run.run(&start.run)), end).await;
    assert!(!ran.unwrap());
    let calls = watched(&w).into_iter();
    let outputs = calls.filter(|c| c.starts_with("put roots/run/drift-plans/"));
    assert_eq!(outputs.count(), 2, "the run's and the pass's");
    assert_eq!(Some(written(&w)), before);
    assert_eq!(plans.drifts.lock().unwrap().len(), 1);
    w.pass().await;
    let failed = ["edge", "app", "dns", "network"].map(|root| (root.into(), DriftState::Failed));
    assert_eq!(found(&w), failed);
    let (state, output) = read(&w, &start.run, "edge").await;
    assert!(
        state == "failed" && output.contains("ended before it planned this root"),
        "{output}"
    );
}

#[tokio::test]
async fn a_store_down_for_longer_ends_a_drift_run_with_what_it_kept() {
    let drift = async |w: &RootsWorld, (start, plans): &(DriftStart, Arc<FakePlans>)| {
        let run = w.f.drift_run(&w.h, start, plans);
        w.h.driven(Box::pin(run.run(&start.run))).await
    };
    let (w, d) = due().await;
    watch(&w, None);
    assert!(drift(&w, &d).await.unwrap());
    let calls = watched(&w).into_iter().enumerate();
    let mut puts = calls.filter(|(_, c)| c.starts_with("put roots/run/drift-plans/"));
    let (second, _) = puts.nth(1).unwrap();

    let (w, d) = due().await;
    let (start, plans) = &d;
    down_from(&w, second);
    let said = drift(&w, &d).await.unwrap_err().to_string();
    // the lease is asked for before the output is written again
    let asked = "reading who holds the lease of the run ";
    let last = ": asked 6 times, the last time: store: roots/run/drift-run: unreachable";
    assert!(said.contains(asked) && said.ends_with(last), "{said}");
    w.h.executor.kill(&start.id);
    w.h.store.heal();
    w.pass().await;
    let failed = |root: &str| (root.to_owned(), DriftState::Failed);
    let (edge, app) = (
        ("edge".into(), DriftState::Clear),
        ("app".into(), DriftState::Clear),
    );
    assert_eq!(
        found(&w),
        [
            edge.clone(),
            failed("app"),
            failed("dns"),
            failed("network")
        ]
    );
    let (state, output) = read(&w, &start.run, "edge").await;
    assert!(
        state == "clear" && output.contains(": No changes."),
        "{output}"
    );
    let (_, output) = read(&w, &start.run, "app").await;
    assert!(
        output.contains("ended before it planned this root"),
        "{output}"
    );

    // the next run
    plan_now(&w, plans).await;
    w.pass().await;
    let drifted = ("network".into(), DriftState::Drifted);
    assert_eq!(found(&w), [edge, app, failed("dns"), drifted]);
}
