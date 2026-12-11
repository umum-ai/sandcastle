//! A fault of the Store in an apply run (engineering/roots.md#run-recovery), which no
//! pass starts again: it asks again itself, each root ends with the outcome
//! its tool gave and each saved plan is given to the tool once; the Store
//! down for longer ends it as the death of its process does. Held at every
//! call the run makes to the Store.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use sandcastle_core::{
    roots::{ApplyState, apply_read, keys},
    store::Store,
};

use crate::common::{
    root_plans::{FakePlans, RootStart},
    roots_world::{PLATFORM, RootsWorld},
};

use applying::{applies, apply_link, apply_start, planned, rest_apply, shows};
use holding::{holder, locks, passes, pr};
use planning::{APPROVER, NET_DNS, opened, published};
use replaced::written;
use store_faults::{
    at_every_call, at_every_call_after_a_long_fault, down_from, paused, watch, watched,
};

use super::*;

/// The calls of an apply run that each must fail once.
const REACHES: [&str; 8] = [
    "get roots/applies/",
    "get roots/run/applies/",
    // the lease, the marks, the outcomes and the end
    "put roots/run/applies/",
    "get roots/run/runs/",
    "get roots/run/sets/",
    "get roots/run/plans/",
    "get roots/run/locks/",
    "put roots/run/logs/",
];

/// Each root's state on the apply's record.
type States = Vec<(String, ApplyState)>;

/// PR `n`'s set of `dns` and `network` admitted, its apply run due: the tool
/// applies `dns` and fails on `network`.
struct Applying {
    n: u64,
    start: RootStart,
    plans: Arc<FakePlans>,
    /// What the record said as each apply of the tool began.
    began: Arc<Mutex<Vec<States>>>,
}

fn states(store: &dyn Store, set: &str) -> States {
    let (_, apply) = apply_read(store, set).unwrap().expect("its apply");
    apply.roots.into_iter().map(|r| (r.root, r.state)).collect()
}

async fn due() -> (RootsWorld, Applying) {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    assert_eq!(rest_apply(&w, APPROVER, &set).await.0, 200);
    w.pass().await;
    (plans.apply_fails.lock().unwrap()).push("roots/network".into());
    let began = Arc::<Mutex<Vec<States>>>::default();
    let (store, all, id) = (w.h.store.clone(), began.clone(), set.clone());
    *plans.applying.lock().unwrap() = Some(Box::new(move || {
        all.lock().unwrap().push(states(&*store.inner, &id));
    }));
    let start = apply_start(&w, &set);
    (
        w,
        Applying {
            n,
            start,
            plans,
            began,
        },
    )
}

/// The directories the tool applied, in order.
fn applied(plans: &FakePlans) -> Vec<String> {
    let name = |a: &crate::common::root_plans::Applied| a.request.root.clone();
    plans.applies().iter().map(name).collect()
}

/// What an apply run the Store failed at `at` leaves: what it leaves without
/// the fault.
async fn ends_as_without(w: &mut RootsWorld, a: &Applying, ended: Result<bool, String>, at: &str) {
    assert_eq!(ended, Ok(true), "{at}");
    assert_eq!(applied(&a.plans), ["dns", "network"], "{at}");
    for (i, given) in a.plans.applies().iter().enumerate() {
        let made = format!("plan {} of ", i + 1);
        assert!(given.plan.starts_with(made.as_bytes()), "{at}: {made}");
        assert!(given.lock.is_some(), "{at}");
    }
    let state = |dns, network| vec![("dns".into(), dns), ("network".into(), network)];
    let began = [
        state(ApplyState::Applying, ApplyState::Pending),
        state(ApplyState::Applied, ApplyState::Applying),
    ];
    assert_eq!(*a.began.lock().unwrap(), began, "{at}");
    let body = published(w, a.n).await;
    assert!(shows(&body, "dns", "applied"), "{at}: {body}");
    let failed = "**apply failed**: held, it keeps this pull request from merging until an \
                      approver's `sandcastle unlock-root demo/hello network`";
    assert!(shows(&body, "network", failed), "{at}: {body}");
    assert!(!body.contains("interrupted"), "{at}: {body}");
    for root in ["dns", "network"] {
        let full = opened(w, &apply_link(&body, root)).await;
        assert!(full.contains("Apply of "), "{at}: {full}");
    }
    w.pass().await;
    assert_eq!(applies(w).len(), 1, "{at}");
    assert_eq!(holder(w, "network"), Some(pr(a.n)), "{at}");
    assert!(locks(w).unlocks.is_empty(), "{at}");
}

#[tokio::test]
async fn an_apply_run_waits_a_fault_of_the_store_out_at_every_call() {
    // where a lease is renewed the run writes a record of its start too
    let reaches = [&REACHES[..], &["put roots/run/starts/"]].concat();
    let run = async |w: &RootsWorld, a: &Applying| {
        let mut run = w.f.root_run(&w.h, &a.start, PLATFORM, &a.plans);
        run.me.renews = true;
        let ended = paused(w, Box::pin(run.apply(&a.start.run)), async || {}).await;
        w.h.executor.kill(&a.start.id);
        ended.map_err(|e| e.to_string())
    };
    at_every_call((&reaches, None), due, run, ends_as_without).await;
}

#[tokio::test]
async fn each_call_of_an_apply_run_has_its_own_time_to_be_asked_again() {
    let run = async |w: &RootsWorld, a: &Applying| {
        let mut run = w.f.root_run(&w.h, &a.start, PLATFORM, &a.plans);
        run.me.renews = true;
        let ended = w.h.driven(Box::pin(run.apply(&a.start.run))).await;
        w.h.executor.kill(&a.start.id);
        ended.map_err(|e| e.to_string())
    };
    at_every_call_after_a_long_fault(due, run, ends_as_without).await;
}

#[tokio::test]
async fn a_run_a_pass_ends_while_it_asks_again_begins_no_tool_and_writes_nothing() {
    let run = async |w: &RootsWorld, a: &Applying| {
        let run = w.f.root_run(&w.h, &a.start, PLATFORM, &a.plans);
        let mut before = None;
        let end = async || {
            w.h.executor.kill(&a.start.id);
            w.pass().await;
            before = Some((written(w), applied(&a.plans)));
        };
        let ended = paused(w, Box::pin(run.apply(&a.start.run)), end).await;
        (ended.unwrap(), before)
    };
    at_every_call(
        (&REACHES, None),
        due,
        run,
        async |w, a, (ended, before), at| {
            let (records_then, tools) = before.expect(at);
            assert_eq!(written(w), records_then, "{at}");
            assert_eq!(applied(&a.plans), tools, "{at}");
            let outcomes = states(&*w.h.store, &a.start.run);
            // `true` only of the run's own end, made and its answer lost
            let interrupted = outcomes.iter().any(|(_, s)| *s == ApplyState::Interrupted);
            assert!(!ended || !interrupted, "{at}: {outcomes:?}");
            assert!(
                outcomes.iter().all(|(_, s)| !s.unsettled()),
                "{at}: {outcomes:?}"
            );
            w.pass().await;
            assert_eq!(applies(w).len(), 1, "{at}");
        },
    )
    .await;
}

#[tokio::test]
async fn an_output_the_store_cannot_keep_costs_no_outcome() {
    let (w, a) = due().await;
    w.h.store.fail(|key| key.starts_with(keys::OUTPUTS));
    let run = w.f.root_run(&w.h, &a.start, PLATFORM, &a.plans);
    let began = w.h.now();
    assert!(w.h.driven(Box::pin(run.apply(&a.start.run))).await.unwrap());
    assert!(
        w.h.now().checked_sub(began).unwrap() > Duration::from_mins(5),
        "both asked again"
    );
    w.h.store.heal();
    let body = published(&w, a.n).await;
    assert!(shows(&body, "dns", "applied"), "{body}");
    assert!(shows(&body, "network", "**apply failed**"), "{body}");
    assert!(!body.contains("apply output"), "{body}");
    assert_eq!(
        body.matches("Apply of ").count(),
        2,
        "the end of each: {body}"
    );
}

/// Down from each call on that the run makes.
#[tokio::test]
async fn a_store_down_for_longer_ends_the_run_as_its_death_does() {
    let apply = async |w: &RootsWorld, a: &Applying| {
        let run = w.f.root_run(&w.h, &a.start, PLATFORM, &a.plans);
        let ended = w.h.driven(Box::pin(run.apply(&a.start.run))).await;
        w.h.executor.kill(&a.start.id);
        ended.map_err(|e| e.to_string())
    };
    let (w, a) = due().await;
    watch(&w, None);
    assert_eq!(apply(&w, &a).await, Ok(true));
    let calls = watched(&w);
    for (n, call) in calls.iter().enumerate() {
        let at = format!("down from call {n}, {call}");
        let (w, a) = due().await;
        down_from(&w, n);
        let said = apply(&w, &a).await.expect_err(&at);
        let (what, times) = said.split_once(": asked ").expect(&said);
        let asks = ["store: reading ", "store: writing ", "store: taking "];
        assert!(asks.iter().any(|a| what.starts_with(a)), "{at}: {said}");
        assert!(
            times.starts_with("6 times, the last time: "),
            "{at}: {said}"
        );
        assert!(times.ends_with(": unreachable"), "{at}: {said}");
        w.h.store.heal();
        let (tools, left) = (applied(&a.plans), states(&*w.h.store, &a.start.run));
        let body = published(&w, a.n).await;
        passes(&w, 2).await;
        for (root, state) in left {
            let reads = match state {
                ApplyState::Applied => "applied",
                ApplyState::Failed => "**apply failed**: held",
                _ => "**apply interrupted**: held",
            };
            assert!(shows(&body, &root, reads), "{at}: {body}");
            assert_eq!(holder(&w, &root), Some(pr(a.n)), "{at}");
        }
        assert!(
            tools.iter().eq(["dns", "network"].iter().take(tools.len())),
            "{at}"
        );
        assert_eq!((applies(&w).len(), applied(&a.plans)), (1, tools), "{at}");
    }
}
