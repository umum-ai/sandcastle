//! A fault of the Store in a plan run (docs/root-runs.md#a-dead-root-run):
//! the run ends as a crash that fails no root, the next pass starts it
//! again, at most three starts in all, until its plan set exists; from then
//! on a pass publishes exactly that set, whether the run learnt of it or
//! not. Held at every call the run makes to the Store.

use std::sync::Arc;

use sandcastle_core::{
    roots::{PlanSet, keys, plan_key, run_read},
    store::Store as _,
};

use crate::common::{
    root_plans::{FakePlans, RootStart},
    roots_world::{PLATFORM, RootsWorld},
};

use applying::offered;
use holding::{NET, passes, root_of};
use planning::{APPROVER, NET_DNS, approved, published, starts};
use status::status;
use store_faults::{RESET, at_every_call};

use super::*;

/// The calls of a plan run that each must fail once.
const REACHES: [&str; 7] = [
    "get roots/run/runs/",
    // the taking of the lease
    "put roots/run/runs/",
    // the config in effect
    "get config/",
    "put roots/run/plans/",
    "put roots/run/locks/",
    "put roots/run/logs/",
    "put roots/run/sets/",
];

/// PR `n` approved, the start due and the double of its plans.
struct Planning {
    n: u64,
    start: RootStart,
    plans: Arc<FakePlans>,
}

/// Runs `start`, whose process is gone then: its error, if any.
async fn ran(w: &RootsWorld, start: &RootStart, plans: &Arc<FakePlans>) -> Option<String> {
    let run = w.f.root_run(&w.h, start, PLATFORM, plans);
    let ran = Box::pin(run.run(&start.run)).await;
    w.h.executor.kill(&start.id);
    ran.err().map(|e| e.to_string())
}

/// The bytes of the set `set`, if it was saved.
fn saved(w: &RootsWorld, set: &str) -> Option<Vec<u8>> {
    let record = w.h.store.get(&format!("{}{set}", keys::PLAN_SETS)).unwrap();
    record.map(|r| r.value)
}

/// The set the last start saved is what the passes publish, and none of them
/// starts another.
async fn publishes(w: &RootsWorld, p: &Planning, at: &str) {
    let (set, started, planned) = (
        saved(w, &p.start.run).expect(at),
        starts(w).len(),
        p.plans.planned().len(),
    );
    let body = published(w, p.n).await;
    assert_eq!(
        offered(&body),
        std::slice::from_ref(&p.start.run),
        "{at}: {body}"
    );
    assert!(!body.contains("plan failed"), "{at}: {body}");
    w.pass().await;
    assert_eq!(saved(w, &p.start.run), Some(set), "{at}");
    assert_eq!(starts(w).len(), started, "{at}");
    assert_eq!(p.plans.planned().len(), planned, "{at}");
}

#[tokio::test]
async fn a_fault_of_the_store_in_a_plan_run_starts_it_again_until_its_set_exists() {
    let prepare = async || {
        let mut w = RootsWorld::new(&[NET_DNS]).await;
        let (n, _, start) = approved(&mut w, NET_DNS.name).await;
        let plans = FakePlans::new();
        (w, Planning { n, start, plans })
    };
    // where a lease is renewed the run writes a record of its start too
    let reaches = [&REACHES[..], &["put roots/run/starts/"]].concat();
    let run = async |w: &RootsWorld, p: &Planning| {
        let mut run = w.f.root_run(&w.h, &p.start, PLATFORM, &p.plans);
        run.me.renews = true;
        let ran = Box::pin(run.run(&p.start.run)).await;
        w.h.executor.kill(&p.start.id);
        ran.err().map(|e| e.to_string())
    };
    at_every_call((&reaches, None), prepare, run, async |w, p, error, at| {
        assert!(error.is_some_and(|e| e.contains(at)), "{at}");
        if saved(w, &p.start.run).is_none() {
            let before = p.plans.planned().len();
            let body = published(w, p.n).await;
            assert!(!body.contains("failed"), "{at}: {body}");
            let [_, again] = starts(w).try_into().expect(at);
            assert_eq!(again.run, p.start.run, "{at}");
            assert_eq!(ran(w, &again, &p.plans).await, None, "{at}");
            assert_eq!(p.plans.planned().len(), before + 2, "{at}");
            let set: PlanSet = serde_json::from_slice(&saved(w, &p.start.run).expect(at)).unwrap();
            assert_eq!(set.attempt, 2, "{at}");
            for (i, root) in set.roots.iter().enumerate() {
                assert!(root.ok, "{at}");
                let file = plan_key(&set.id, 2, &root.root);
                let file = w.h.store.get(&file).unwrap().expect(at).value;
                let made = format!("plan {} of ", before + i + 1);
                assert!(file.starts_with(made.as_bytes()), "{at}: {made}");
            }
        }
        publishes(w, p, at).await;
    })
    .await;
}

/// [`NET`] approved, its first two starts dead before they did anything.
async fn twice_dead() -> (RootsWorld, Planning) {
    let mut w = RootsWorld::new(&[NET]).await;
    let (n, _, first) = approved(&mut w, NET.name).await;
    w.h.executor.kill(&first.id);
    w.pass().await;
    w.h.executor.kill(&starts(&w)[1].id);
    w.pass().await;
    let [_, _, start] = starts(&w).try_into().unwrap();
    let plans = FakePlans::new();
    (w, Planning { n, start, plans })
}

/// What PR `n`'s reply and its status say of `network`, whose root run gave
/// up, over two more passes that start nothing.
async fn given_up(w: &RootsWorld, n: u64) -> [String; 2] {
    let body = published(w, n).await;
    passes(w, 2).await;
    assert_eq!(starts(w).len(), 3);
    let (code, st) = status(w, APPROVER, n).await;
    assert_eq!(code, 200, "{st}");
    let network = root_of(&st, "network");
    assert_eq!(network["state"], "failed", "{st}");
    [body, network["cause"].as_str().unwrap().to_owned()]
}

#[tokio::test]
async fn the_failure_after_the_third_start_names_the_fault_it_ended_on() {
    let run = async |w: &RootsWorld, p: &Planning| ran(w, &p.start, &p.plans).await;
    at_every_call(
        (&REACHES, None),
        twice_dead,
        run,
        async |w, p, error, at| {
            assert!(error.is_some_and(|e| e.contains(at)), "{at}");
            if saved(w, &p.start.run).is_some() {
                return publishes(w, p, at).await;
            }
            for said in given_up(w, p.n).await {
                assert!(said.contains("on each of its 3 starts"), "{at}: {said}");
                assert!(said.contains(at), "{at}: {said}");
            }
        },
    )
    .await;
}

#[tokio::test]
async fn a_failure_names_no_fault_of_an_earlier_start() {
    let mut w = RootsWorld::new(&[NET]).await;
    let (n, _, first) = approved(&mut w, NET.name).await;
    let plans = FakePlans::new();
    w.h.store.fail(|key| key.starts_with(keys::PLANS));
    assert!(ran(&w, &first, &plans).await.is_some());
    w.h.store.heal();
    let (_, record) = run_read(&*w.h.store, &first.run).unwrap().unwrap();
    assert!(record.fault.unwrap().contains(keys::PLANS));
    for dead in 1..3 {
        w.pass().await;
        w.h.executor.kill(&starts(&w)[dead].id);
    }
    for said in given_up(&w, n).await {
        assert!(said.contains("on each of its 3 starts"), "{said}");
        assert!(!said.contains("fault of the Store"), "{said}");
        assert!(
            !said.contains(RESET) && !said.contains(keys::PLANS),
            "{said}"
        );
    }
}
