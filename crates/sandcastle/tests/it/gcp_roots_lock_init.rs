//! The lock a start killed in `init` left on the state it was making
//! (`engineering/gcp-recovery.md#root-backend-locks`): both tools take it whatever `-lock` says, so
//! a drift run leaves one too, and the next `init` fails on it.

use sandcastle_core::roots::keys::DRIFT_RUN;
use serde_json::Value;

use crate::gcp_world::{
    APPROVER,
    roots::{NETWORK, Roots, STATES},
    roots_locks::{NETWORK_LOCAL, owner},
};

const STATE: &str = "network/default.tfstate";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_of_a_plan_killed_making_the_state_goes_before_the_next() {
    let roots = Roots::quiet().await;
    roots.stand.google.remove(STATES, STATE);
    let n = roots.open(NETWORK).await;
    let dead = roots.planning(n).await;
    roots.killed_in(&dead, "init").await;
    assert_eq!(roots.lock("network").unwrap().1, owner(&dead));
    assert_eq!(roots.stand.google.object(STATES, STATE), None);
    roots.stale();
    let next = roots.launched("root-run").await;
    assert_eq!(roots.run(&next).await, Ok(true));
    roots.pass().await;
    assert_eq!(roots.states(n).await, ["network: planned"]);
    assert_eq!(roots.lock("network"), None);
}

/// A world whose first drift run was killed while it made `network`'s
/// state, and its execution.
async fn drift_killed() -> (Roots, String) {
    let roots = Roots::new().await;
    let drift = roots.launched("drift-run").await;
    roots.killed_in(&drift, "init network").await;
    roots.stale();
    roots.pass().await;
    let owner = owner(&drift);
    assert_eq!(roots.lock("network").unwrap().1, owner);
    (roots, owner)
}

/// A drift plan on demand: the record it left, and its execution.
async fn drift_now(roots: &Roots) -> (Value, sandcastle_gcp::double::run::Ran) {
    roots.rest("POST", "/v1/drift-plans", APPROVER).await;
    let drift = roots.executions("drift-run").pop().unwrap();
    (roots.stored(DRIFT_RUN), drift)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_of_a_drift_run_killed_making_the_state_goes_with_the_next() {
    let (roots, _) = drift_killed().await;
    let (record, drift) = drift_now(&roots).await;
    assert_eq!(roots.run(&drift).await, Ok(true));
    assert_eq!(roots.lock("network"), None);
    let output = format!(
        "roots/run/drift-plans/{}/network",
        record["id"].as_str().unwrap()
    );
    assert_eq!(roots.stored(&output)["state"], "drifted");
}

/// The one record of the drift run names a later one by the time a plan
/// meets the lock: its start still tells that it is dead.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_of_a_drift_run_whose_record_was_replaced_goes() {
    let (roots, dead) = drift_killed().await;
    let (record, _) = drift_now(&roots).await;
    assert!(!dead.contains(record["key"].as_str().unwrap()));
    let n = roots.open(NETWORK).await;
    roots.planned(n).await;
    assert_eq!(roots.states(n).await, ["network: planned"]);
    assert_eq!(roots.lock("network"), None);
}

/// A root that carries a local state never gets to write its backend down:
/// its lock is nowhere known, and nothing is deleted. It goes with the first
/// run once that state is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_of_a_root_with_a_local_state_goes_once_that_is_gone() {
    let roots = Roots::quiet().await;
    let before = roots.stand.google.storage_calls().len();
    let n = roots.open(NETWORK_LOCAL).await;
    let dead = roots.planning(n).await;
    roots.killed_in(&dead, "init").await;
    let left = roots.lock("network").unwrap();
    assert_eq!(left.1, owner(&dead));
    roots.stale();
    let next = roots.launched("root-run").await;
    assert_eq!(roots.run(&next).await, Ok(true));
    roots.pass().await;
    let cause = roots.cause(n, "network").await;
    assert!(cause.contains("tofu init failed"), "{cause}");
    assert_eq!(roots.lock("network"), Some(left));
    let calls = roots.stand.google.storage_calls();
    assert!(calls[before..].iter().all(|c| c.bucket != STATES));

    let clean = roots.open(NETWORK).await;
    roots.planned(clean).await;
    assert_eq!(roots.states(clean).await, ["network: planned"]);
    assert_eq!(roots.lock("network"), None);
}
