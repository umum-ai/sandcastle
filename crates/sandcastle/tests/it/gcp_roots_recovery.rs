//! A dead run of the long-lived roots on Google Cloud
//! (`engineering/gcp-recovery.md#launches-and-leases`): a plan run dead before its set is saved gets three
//! starts, each an execution and a mark of its own, then its root reads
//! failed until an approval starts it afresh; a dead apply keeps what it
//! did and its holds. No run whose renewals are fresh is taken for dead.

use std::time::Duration;

use sandcastle_core::{
    ops::LEASE_LIVENESS,
    roots::{ROOT_LOCKS, STARTS},
};
use serde_json::json;

use crate::gcp_world::roots::{NETWORK, NETWORK_DNS, PLATFORM, Roots};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_recovery_gives_a_plan_run_three_starts_then_starts_it_afresh() {
    let roots = Roots::quiet().await;
    let clock = &roots.stand.clock;
    let n = roots.open(NETWORK).await;
    let id = roots.approve(n).await;
    roots.pass().await;
    let runs = || roots.executions("root-run");
    for start in 1..=STARTS {
        let ran = runs().pop().unwrap();
        roots.killed_at(&ran, "before-plan-set-save").await;
        // reported failed, its last renewal within the window: alive
        clock.advance(LEASE_LIVENESS.checked_sub(Duration::from_secs(1)).unwrap());
        roots.pass().await;
        assert_eq!(u64::try_from(runs().len()).unwrap(), start);
        assert_eq!(roots.states(n).await, ["network: waiting_for_plan"]);
        clock.advance(Duration::from_secs(1));
        roots.pass().await;
    }
    assert_eq!(roots.states(n).await, ["network: failed"]);
    let reply = roots.reply(n).await;
    let cause = "`network`: **plan failed**: its root run died before it saved";
    assert!(reply.contains(cause), "{reply}");
    roots.pass().await;
    assert_eq!(runs().len(), 3);

    assert_eq!(roots.approve(n).await, id);
    roots.pass().await;
    let last = runs().pop().unwrap();
    assert_eq!(roots.run(&last).await, Ok(true));
    roots.pass().await;
    assert_eq!(roots.states(n).await, ["network: planned"]);

    // every start's mark stays, saying what it was a start of
    let run = &roots.record(n).approved.unwrap().sets[0].id;
    assert_eq!(runs().len(), 4);
    for (attempt, ran) in (1..).zip(runs()) {
        let said = json!({"kind": "plan", "run": run, "attempt": attempt, "execution": ran.name});
        assert_eq!(roots.mark(&ran), said);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_recovery_ends_a_dead_apply_with_its_outcomes_and_holds() {
    let roots = Roots::quiet().await;
    let n = roots.open(NETWORK_DNS).await;
    roots.approve(n).await;
    roots.pass().await;
    let [plan] = roots.executions("root-run").try_into().unwrap();
    assert_eq!(roots.run(&plan).await, Ok(true));
    roots.pass().await;
    let set = roots.record(n).approved.unwrap().sets[0].id.clone();
    roots.apply(&set).await;
    roots.pass().await;
    let [apply] = roots.executions("root-apply").try_into().unwrap();
    roots.killed_at(&apply, "between-root-applies").await;
    roots.pass().await;
    assert_eq!(roots.states(n).await, ["network: applied", "dns: applying"]);

    roots.stand.clock.advance(LEASE_LIVENESS);
    roots.pass().await;
    let states = ["network: applied", "dns: apply_interrupted"];
    assert_eq!(roots.states(n).await, states);
    let reply = roots.reply(n).await;
    assert!(reply.contains("**apply interrupted**"), "{reply}");
    let names = roots.stand.google.names("store").into_iter();
    let [locks]: [String; 1] = (names.filter(|k| k.starts_with(ROOT_LOCKS)))
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    for root in ["network", "dns"] {
        let hold = &roots.stored(&locks)["roots"][root]["hold"];
        assert_eq!(hold["pr"], json!(format!("{PLATFORM}#{n}")), "{root}");
    }
    roots.pass().await;
    assert_eq!(roots.executions("root-apply"), [apply]);
}
