//! The read of the lock a dead start may have left on a root's state on
//! Google Cloud (`docs/gcp-root-locks.md`) meets a fault: one that passes is
//! asked again and the plan is as without it; a lock that cannot be read
//! stays, and the tool's own message stands.

use std::time::Duration;

use sandcastle_core::again::SILENCE;
use sandcastle_gcp::double::{
    faults::{Asked, Fault},
    run::{End, Ran},
};

use crate::gcp_world::{
    roots::{NETWORK, Roots, STATES},
    roots_locks::owner,
    walk::repeating,
};

/// A PR whose first plan start died holding the lock, and its next start.
async fn left() -> (Roots, u64, Ran, Ran) {
    let roots = Roots::quiet().await;
    let n = roots.open(NETWORK).await;
    let dead = roots.planning(n).await;
    roots.killed_in(&dead, "plan").await;
    roots.stale();
    let next = roots.launched("root-run").await;
    (roots, n, dead, next)
}

/// The requests for the lock on `network`, by their method, after the first
/// `before`, which the runs before made.
fn asked(roots: &Roots, before: usize) -> Vec<String> {
    let calls = roots.stand.google.storage_calls().into_iter();
    calls
        .filter(|c| c.bucket == STATES && c.object == "network/default.tflock")
        .map(|c| c.method)
        .skip(before)
        .collect()
}

/// What the tools ran after the first `before` commands, in order.
fn commands(roots: &Roots, before: usize) -> Vec<String> {
    let ran = roots.tofu().ran().into_iter().skip(before);
    ran.map(|r| r.verb).collect()
}

/// No fault, a 503 and 20 s without an answer: the same plan, by the same
/// commands, the lock read once more for the fault, after its pause.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_whose_read_meets_a_short_fault_goes_all_the_same() {
    for fault in [None, Some(Fault::Status(503)), Some(Fault::Silent)] {
        let (roots, n, _, next) = left().await;
        let (clock, faults) = (&roots.stand.clock, &roots.stand.google.faults);
        let (before, reads) = (roots.tofu().ran().len(), asked(&roots, 0).len());
        if let Some(fault) = fault {
            faults.meet(Asked::ToolLock, fault, 1);
        }
        let container = roots.start(&next);
        if matches!(fault, Some(Fault::Silent)) {
            faults.met().await;
            clock.until_limited().await;
            clock.advance(SILENCE);
        }
        if fault.is_some() {
            let pause = Duration::from_secs(5);
            clock.until_sleeping_for(pause).await;
            assert_eq!(asked(&roots, reads), ["MEDIA"], "{fault:?}");
            clock.advance(pause);
        }
        assert_eq!(container.await.unwrap(), Ok(true), "{fault:?}");
        roots.stand.google.run.end(&next.name, End::Succeeded);
        let requests: &[&str] = match fault {
            None => &["MEDIA", "DELETE"],
            Some(_) => &["MEDIA", "MEDIA", "DELETE"],
        };
        assert_eq!(asked(&roots, reads), requests, "{fault:?}");
        assert_eq!(commands(&roots, before), ["init", "plan"], "{fault:?}");
        roots.pass().await;
        assert_eq!(roots.states(n).await, ["network: planned"], "{fault:?}");
        assert_eq!(roots.lock("network"), None);
        assert_eq!(roots.executions("root-run").len(), 2, "{fault:?}");
    }
}

/// A 403 settles the read at once, and a 503 each time once the repeats are
/// used up: nothing is deleted, and the plan fails on the lock as the tool
/// says it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_that_cannot_be_read_stays() {
    for (status, times) in [(403, 1), (503, 6)] {
        let (roots, n, dead, next) = left().await;
        let lock = roots.lock("network");
        let (before, reads) = (roots.tofu().ran().len(), asked(&roots, 0).len());
        let faults = &roots.stand.google.faults;
        faults.meet(Asked::ToolLock, Fault::Status(status), usize::MAX);
        let returned = repeating(&roots.stand, roots.run(&next)).await;
        assert_eq!(returned, Ok(true), "{status}");
        assert_eq!(asked(&roots, reads), vec!["MEDIA"; times], "{status}");
        assert_eq!(commands(&roots, before), ["init", "plan"], "{status}");
        assert_eq!(roots.lock("network"), lock);
        roots.pass().await;
        let cause = roots.cause(n, "network").await;
        assert!(cause.contains("Error acquiring the state lock"), "{cause}");
        assert!(cause.contains(&owner(&dead)), "{cause}");
    }
}
