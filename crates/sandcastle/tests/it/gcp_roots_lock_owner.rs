//! The questions whose the backend lock on a root's state is
//! (`engineering/gcp-recovery.md#root-backend-locks`) meet a fault: the Store's is the run's own,
//! Cloud Run's ends the look and leaves the lock, and no lock goes on what
//! was known before a pause.

use sandcastle_core::{
    clock::Clock,
    roots::{ROOT_LOCKS, keys},
};
use sandcastle_gcp::{
    double::{
        faults::{Asked, Fault},
        run::{End, Ran},
    },
    root_locks::LOCK_POLL,
};
use serde_json::json;

use crate::gcp_world::{
    roots::{NETWORK, NETWORK_DNS, Roots, STATES},
    roots_faults::{DOWN, PAUSE, REPEATS},
    roots_locks::{key, owner, taken_by},
};

/// The owner's renewal is past its window when it is read, Cloud Run's
/// answer fails once, and the owner renews in the pause: reported cancelled
/// after it, it still counts alive, and its lock is waited for.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_owner_that_renews_while_it_is_asked_about_keeps_its_lock() {
    let roots = Roots::quiet().await;
    let (one, two) = (roots.open(NETWORK).await, roots.open(NETWORK_DNS).await);
    let slow = roots.planning(one).await;
    let held = roots.tofu().hold("plan");
    let container = roots.start(&slow);
    held.reached.await.unwrap();
    // it renews no more by itself, and Cloud Run says it runs
    container.abort();
    let _ = container.await;
    roots.stale();
    let lock = roots.lock("network");
    assert_eq!(lock.as_ref().unwrap().1, owner(&slow));

    let next = roots.planning(two).await;
    let (google, clock) = (&roots.stand.google, &roots.stand.clock);
    let calls = roots.lock_calls(0).len();
    let waiting = roots.looking(&next).await;
    let asked = roots.requests(Asked::Execution);
    google.faults.meet(Asked::Execution, DOWN, 1);
    clock.advance(PAUSE);
    clock.until_sleeping_for(PAUSE).await;
    assert_eq!(roots.requests(Asked::Execution), asked + 1);
    let record = format!("{}{}", keys::ROOT_STARTS, key(&slow));
    let renewed = json!({"execution": slow.name, "renewed": clock.now().as_secs()});
    google.put("store", &record, renewed.to_string().as_bytes(), None);
    google.run.cancel(&slow.name);
    clock.advance(PAUSE);
    clock.until_sleeping_for(LOCK_POLL).await;
    assert_eq!(roots.requests(Asked::Execution), asked + 2);
    assert_eq!(roots.lock_calls(calls), ["MEDIA", "MEDIA"]);
    assert_eq!(roots.lock("network"), lock);

    // it gives the lock back
    google.remove(STATES, "network/default.tflock");
    clock.advance(LOCK_POLL);
    assert_eq!(waiting.await.unwrap(), Ok(true));
    assert!(!roots.lock_calls(calls).contains(&"DELETE".to_owned()));
    roots.pass().await;
    let states = ["network: planned", "dns: planned"];
    assert_eq!(roots.states(two).await, states);
}

/// The lock of `dead`, met by the plan run `next` of PR `n`, the read of the
/// Store's `record` failing once: the run crashes, the lock stays, and the
/// start a pass launches releases it and plans.
async fn crashes((roots, n, next): (&Roots, u64, &Ran), record: &'static str) {
    let before = (roots.lock("network"), roots.tofu().ran().len());
    assert!(before.0.is_some());
    let container = roots.looking(next).await;
    let read = Asked::Read(record);
    roots.stand.google.faults.meet(read, DOWN, 1);
    roots.stand.clock.advance(PAUSE);
    let error = container.await.unwrap().unwrap_err();
    assert!(error.contains("503"), "{record}: {error}");
    roots.stand.google.run.end(&next.name, End::Failed);
    assert_eq!(roots.lock("network"), before.0, "{record}");
    assert_eq!(roots.commands(before.1), ["init network"], "{record}");
    let again = roots.launched("root-run").await;
    assert_eq!(roots.run(&again).await, Ok(true), "{record}");
    roots.pass().await;
    assert_eq!(roots.states(n).await, ["network: planned"], "{record}");
    assert_eq!(roots.lock("network"), None, "{record}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_owner_the_store_does_not_tell_crashes_a_plan_run() {
    for record in [keys::LAUNCHES, keys::ROOT_STARTS] {
        let (roots, n, _, next) = Roots::left().await;
        crashes((&roots, n, &next), record).await;
    }
    // the unlocks: asked about a dead apply's lock
    let roots = Roots::quiet().await;
    let n = roots.open(NETWORK).await;
    let set = roots.planned(n).await;
    roots.apply(&set).await;
    let apply = roots.launched("root-apply").await;
    roots.killed_in(&apply, "apply").await;
    roots.stale();
    roots.pass().await;
    roots.act(n, "close").await;
    roots.unlock("network").await;
    let other = roots.open(NETWORK).await;
    let next = roots.planning(other).await;
    crashes((&roots, other, &next), ROOT_LOCKS).await;
}

/// A PR's apply, launched, and a dead plan start whose lock is on `network`.
async fn left_to_an_apply() -> (Roots, u64, Ran, Ran) {
    let (roots, n, dead, next) = Roots::left().await;
    assert_eq!(roots.run(&next).await, Ok(true));
    roots.pass().await;
    let set = roots.record(n).approved.unwrap().sets[0].id.clone();
    roots.apply(&set).await;
    let apply = roots.launched("root-apply").await;
    roots.plant("network", &taken_by(&owner(&dead)));
    (roots, n, dead, apply)
}

/// The run `ran`, which meets the lock on `network` of a dead start, the
/// read of the Store's `record` failing once: it waits the fault out, the
/// lock there, then releases it and ends.
async fn waits(roots: &Roots, ran: &Ran, record: &'static str) {
    let lock = roots.lock("network");
    assert!(lock.is_some());
    let container = roots.looking(ran).await;
    let read = Asked::Read(record);
    roots.stand.google.faults.meet(read, DOWN, 1);
    roots.stand.clock.advance(PAUSE);
    roots.stand.clock.until_sleeping_for(PAUSE).await;
    assert_eq!(roots.requests(read), 1, "{record}");
    assert_eq!(roots.lock("network"), lock, "{record}");
    roots.stand.clock.advance(PAUSE);
    assert_eq!(container.await.unwrap(), Ok(true), "{record}");
    roots.stand.google.run.end(&ran.name, End::Succeeded);
    assert_eq!(roots.lock("network"), None, "{record}");
    roots.pass().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_owner_the_store_does_not_tell_is_waited_out_by_an_apply() {
    for record in [keys::LAUNCHES, keys::ROOT_STARTS] {
        let (roots, n, _, apply) = left_to_an_apply().await;
        waits(&roots, &apply, record).await;
        assert_eq!(roots.states(n).await, ["network: applied"], "{record}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_owner_the_store_does_not_tell_is_waited_out_by_a_drift_run() {
    for record in [keys::LAUNCHES, keys::ROOT_STARTS] {
        // its first pass launches the day's drift plan too
        let roots = Roots::new().await;
        let n = roots.open(NETWORK).await;
        let dead = roots.planning(n).await;
        roots.killed_in(&dead, "plan").await;
        roots.stale();
        let [drift] = roots.executions("drift-run").try_into().unwrap();
        waits(&roots, &drift, record).await;
        let drift = roots.stored(keys::DRIFT_RUN);
        assert_eq!(drift["recorded"], true, "{record}: {drift}");
    }
}

/// The run `ran`, which meets the lock on `network` of a dead start, and
/// whose question whether that lives meets `fault` the next `times` times:
/// it is asked at the seconds `at`, and nothing is waited for after.
async fn asks(roots: &Roots, ran: &Ran, (fault, times): (Fault, usize), at: &[u64]) {
    let (faults, clock) = (&roots.stand.google.faults, &roots.stand.clock);
    let before = roots.tofu().ran().len();
    let container = roots.looking(ran).await;
    faults.meet(Asked::Execution, fault, times);
    clock.advance(PAUSE);
    let began = clock.now();
    let (returned, asked) = roots.timed(Asked::Execution, 2, container).await;
    assert_eq!(returned.unwrap(), Ok(true), "{fault:?}");
    assert_eq!(asked, at, "{fault:?}");
    let took = clock.now().checked_sub(began).unwrap().as_secs();
    assert_eq!(Some(&took), at.last(), "{fault:?}");
    roots.stand.google.run.end(&ran.name, End::Succeeded);
    faults.meet(Asked::Execution, fault, 0);
    let verb = ran.args[0].strip_prefix("root-").unwrap();
    let verb = verb.replace("run", "plan");
    let commands = ["init network".to_owned(), format!("{verb} network")];
    assert_eq!(roots.commands(before), commands, "{fault:?}");
    roots.pass().await;
}

/// Whether the owner lives is asked again after a fault that passes, and the
/// run ends as without it. A question Cloud Run refuses, or does not answer
/// as often as it is asked, ends the look: the lock stays and the tool fails
/// on it as it says it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_owner_cloud_run_does_not_tell_keeps_its_lock() {
    for apply in [false, true] {
        let left = async || {
            if apply {
                left_to_an_apply().await
            } else {
                Roots::left().await
            }
        };
        let (roots, n, _, ran) = left().await;
        asks(&roots, &ran, (DOWN, 1), &REPEATS[..2]).await;
        assert_eq!(roots.lock("network"), None);
        let done = if apply { "applied" } else { "planned" };
        assert_eq!(roots.states(n).await, [format!("network: {done}")]);

        for (fault, at) in [(Fault::Status(403), &REPEATS[..1]), (DOWN, &REPEATS)] {
            let (roots, n, dead, ran) = left().await;
            let (lock, calls) = (roots.lock("network"), roots.lock_calls(0).len());
            asks(&roots, &ran, (fault, usize::MAX), at).await;
            assert_eq!(roots.lock("network"), lock, "{fault:?}");
            assert_eq!(roots.lock_calls(calls), ["MEDIA", "MEDIA"], "{fault:?}");
            let reply = roots.reply(n).await;
            for said in ["Error acquiring the state lock", &owner(&dead)] {
                assert!(reply.contains(said), "{reply}");
            }
        }
    }
}
