//! The lock of a start of Sandcastle's that lives (`engineering/gcp-recovery.md#root-backend-locks`):
//! the run that meets it waits, on the clock, until it is given back or its
//! start is dead. That start tells by itself whether it lives, whatever
//! became of its run's record. One that outlives the wait is
//! [`super::gcp_roots_foreign_lock`]'s.

use std::time::Duration;

use sandcastle_core::{
    clock::Clock,
    ops::LEASE_LIVENESS,
    roots::{Run, keys},
};
use sandcastle_gcp::{double::run::Ran, root_locks::LOCK_POLL};
use serde_json::json;
use tokio::task::JoinHandle;

use crate::gcp_world::{
    roots::{NETWORK, NETWORK_DNS, Returned, Roots},
    roots_locks::{key, owner},
};

/// Lets a minute go by while `living` renews and `waiting` waits for its
/// lock on `network`, which stays.
async fn a_minute(roots: &Roots, living: &Ran, waiting: &JoinHandle<Returned>) {
    let lock = roots.lock("network").unwrap();
    assert_eq!(lock.1, owner(living));
    for _ in 0..12 {
        roots.stand.clock.until_sleeping(3).await;
        roots.stand.clock.advance(LOCK_POLL);
    }
    roots.stand.clock.until_sleeping(3).await;
    assert!(!waiting.is_finished());
    assert_eq!(roots.lock("network"), Some(lock));
}

/// A push voids a plan whose run still renews: no pass looks at that run
/// again, and it is killed only then. Another PR's plan waits for it to
/// count dead, and releases its lock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_of_a_run_a_push_voided_goes_once_it_is_killed() {
    let roots = Roots::quiet().await;
    let n = roots.open(NETWORK).await;
    let voided = roots.planning(n).await;
    let held = roots.tofu().hold("plan");
    let container = roots.start(&voided);
    held.reached.await.unwrap();
    roots.act(n, "push").await;
    assert!(roots.record(n).approved.is_none());
    let other = roots.open(NETWORK_DNS).await;
    let plan = roots.planning(other).await;
    let waiting = roots.start(&plan);
    a_minute(&roots, &voided, &waiting).await;

    roots.kill(&voided, container).await;
    let (planned, waited) = roots.waited(waiting, 0).await;
    assert_eq!(planned, Ok(true));
    assert!(waited <= LEASE_LIVENESS, "{waited:?}");
    roots.pass().await;
    let states = ["network: planned", "dns: planned"];
    assert_eq!(roots.states(other).await, states);
    assert_eq!(roots.lock("network"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_of_a_living_start_is_waited_for_until_it_is_given_back() {
    let roots = Roots::quiet().await;
    let (one, two) = (roots.open(NETWORK).await, roots.open(NETWORK_DNS).await);
    let first = roots.planning(one).await;
    let held = roots.tofu().hold("plan");
    let container = roots.start(&first);
    held.reached.await.unwrap();
    let second = roots.planning(two).await;
    let waiting = roots.start(&second);
    a_minute(&roots, &first, &waiting).await;

    held.release.send(()).unwrap();
    assert_eq!(container.await.unwrap(), Ok(true));
    let (planned, waited) = roots.waited(waiting, 0).await;
    assert_eq!(planned, Ok(true));
    assert!(waited <= LOCK_POLL, "{waited:?}");
    roots.pass().await;
    assert_eq!(roots.states(one).await, ["network: planned"]);
    let states = ["network: planned", "dns: planned"];
    assert_eq!(roots.states(two).await, states);
}

/// A start that lost its lease in its tool goes on renewing its own record:
/// reported ended by Cloud Run, its run's record a later start's, it still
/// counts alive.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_of_a_start_that_lost_its_lease_stays_while_it_renews() {
    let roots = Roots::quiet().await;
    let (one, two) = (roots.open(NETWORK).await, roots.open(NETWORK_DNS).await);
    let first = roots.planning(one).await;
    let held = roots.tofu().hold("plan");
    let container = roots.start(&first);
    held.reached.await.unwrap();
    let run = roots.mark(&first)["run"].as_str().unwrap().to_owned();
    assert_eq!(roots.mark(&first)["kind"], json!(Run::Plan));
    let record = format!("{}{run}", keys::ROOT_RUNS);
    let mut later = roots.stored(&record);
    (later["key"], later["renewed"]) = (json!("later"), json!(null));
    let google = &roots.stand.google;
    google.put("store", &record, later.to_string().as_bytes(), None);
    google.run.cancel(&first.name);

    let second = roots.planning(two).await;
    let waiting = roots.start(&second);
    a_minute(&roots, &first, &waiting).await;
    a_minute(&roots, &first, &waiting).await;
    let start = roots.stored(&format!("{}{}", keys::ROOT_STARTS, key(&first)));
    let now = roots.stand.clock.now();
    let renewed = Duration::from_secs(start["renewed"].as_u64().unwrap());
    assert!(
        now.checked_sub(renewed).unwrap() < LEASE_LIVENESS,
        "{start}"
    );
    assert_eq!(start["execution"], json!(first.name));

    held.release.send(()).unwrap();
    assert_eq!(container.await.unwrap(), Ok(false));
    assert_eq!(roots.waited(waiting, 0).await.0, Ok(true));
    roots.pass().await;
    let states = ["network: planned", "dns: planned"];
    assert_eq!(roots.states(two).await, states);
}
