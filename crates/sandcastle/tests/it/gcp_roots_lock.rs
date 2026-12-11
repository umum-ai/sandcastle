//! The backend lock a dead start left on a root's state on Google Cloud
//! (`engineering/gcp-recovery.md#root-backend-locks`): the next run that is to use the root releases
//! it, whichever PR it is for, by the owner the tool wrote into it. Locks
//! left in `init` are [`super::gcp_roots_lock_init`]'s, those of a start
//! that lives [`super::gcp_roots_lock_living`]'s.

use std::collections::BTreeSet;

use sandcastle_core::roots::STARTS;

use crate::gcp_world::{
    roots::{NETWORK, NETWORK_DNS, Roots, STATES},
    roots_locks::{owner, taken_by},
};

/// Every start of a plan run really plans: the lock of the one before is
/// gone, and so is the third's for the approval that starts it afresh.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_of_each_dead_plan_start_goes_before_the_next() {
    let roots = Roots::quiet().await;
    let n = roots.open(NETWORK).await;
    roots.approve(n).await;
    let mut owners = BTreeSet::new();
    for _ in 1..=STARTS {
        let ran = roots.launched("root-run").await;
        roots.killed_in(&ran, "plan").await;
        let (_, who) = roots.lock("network").unwrap();
        assert_eq!(who, owner(&ran));
        owners.insert(who);
        roots.stale();
    }
    assert_eq!(owners.len(), 3, "{owners:?}");
    roots.pass().await;
    assert_eq!(roots.states(n).await, ["network: failed"]);

    roots.planned(n).await;
    assert_eq!(roots.states(n).await, ["network: planned"]);
    assert_eq!(roots.lock("network"), None);
}

/// After a first, a second and a third dead start, another PR plans the
/// root before the first one's next start does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_of_a_first_dead_plan_start_goes_for_another_pull_requests_plan() {
    another_plans_after(1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_of_a_second_dead_plan_start_goes_for_another_pull_requests_plan() {
    another_plans_after(2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_of_a_third_dead_plan_start_goes_for_another_pull_requests_plan() {
    another_plans_after(3).await;
}

/// Another PR plans the root after `dead` starts of the first one's died.
async fn another_plans_after(dead: u64) {
    let roots = Roots::quiet().await;
    let (n, other) = (roots.open(NETWORK).await, roots.open(NETWORK_DNS).await);
    roots.approve(n).await;
    for _ in 0..dead {
        let ran = roots.launched("root-run").await;
        roots.killed_in(&ran, "plan").await;
        roots.stale();
    }
    roots.planned(other).await;
    let states = ["network: planned", "dns: planned"];
    assert_eq!(roots.states(other).await, states, "after {dead}");
    assert_eq!(roots.lock("network"), None);
}

/// The interrupted apply of a PR closed since: its unlock plans nothing,
/// and the next PR to plan the root releases the lock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_of_an_apply_goes_after_an_unlock_that_plans_nothing() {
    let roots = Roots::quiet().await;
    let n = roots.open(NETWORK).await;
    let set = roots.planned(n).await;
    roots.apply(&set).await;
    let apply = roots.launched("root-apply").await;
    roots.killed_in(&apply, "apply").await;
    roots.stale();
    roots.pass().await;
    roots.act(n, "close").await;
    let unlocked = roots.unlock("network").await;
    assert_eq!(unlocked["replanned"], false, "{unlocked}");
    let plans = roots.executions("root-run").len();
    roots.pass().await;
    assert_eq!(roots.executions("root-run").len(), plans);
    assert_eq!(roots.lock("network").unwrap().1, owner(&apply));

    let other = roots.open(NETWORK).await;
    roots.planned(other).await;
    assert_eq!(roots.states(other).await, ["network: planned"]);
    assert_eq!(roots.lock("network"), None);
}

/// Someone takes the lock between the read of the dead start's and its
/// delete: theirs stays, and the plan fails on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_replaced_between_its_read_and_its_delete_stays() {
    let roots = Roots::quiet().await;
    let n = roots.open(NETWORK).await;
    let dead = roots.planning(n).await;
    roots.killed_in(&dead, "plan").await;
    roots.stale();
    let google = &roots.stand.google;
    google.replace_after_read(STATES, "network/default.tflock", &taken_by("alice@laptop"));
    let next = roots.launched("root-run").await;
    assert_eq!(roots.run(&next).await, Ok(true));
    assert_eq!(roots.lock("network").unwrap().1, "alice@laptop");
    let calls = google.storage_calls();
    assert!(
        calls
            .iter()
            .any(|c| c.method == "DELETE" && c.bucket == STATES)
    );
    roots.pass().await;
    let cause = roots.cause(n, "network").await;
    assert!(cause.contains("alice@laptop"), "{cause}");
}

/// What the launcher prepares is what tells the lock: where the tool does
/// not see it, a dead start's lock has no owner of Sandcastle's, and stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_without_the_launchers_preparation_stays() {
    let roots = Roots::quiet().await;
    roots.tofu().unprepare();
    let n = roots.open(NETWORK).await;
    let dead = roots.planning(n).await;
    roots.killed_in(&dead, "plan").await;
    let left = roots.lock("network").unwrap();
    assert_eq!(left.1, "root@localhost");
    roots.stale();
    let next = roots.launched("root-run").await;
    assert_eq!(roots.run(&next).await, Ok(true));
    roots.pass().await;
    let cause = roots.cause(n, "network").await;
    assert!(cause.contains("Who:       root@localhost"), "{cause}");
    assert_eq!(roots.lock("network"), Some(left));
}
