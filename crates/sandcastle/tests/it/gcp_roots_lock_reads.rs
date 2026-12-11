//! The read of the lock a dead start may have left on a root's state on
//! Google Cloud (`engineering/gcp-recovery.md#root-backend-locks`) meets a fault: one that passes is
//! asked again and the plan is as without it; a lock that cannot be read
//! stays, and the tool's own message stands.

use std::time::Duration;

use sandcastle_core::again::SILENCE;
use sandcastle_gcp::double::{
    faults::{Asked, Fault},
    run::End,
};

use crate::gcp_world::{roots::Roots, roots_locks::owner, walk::repeating};

/// No fault, a 503 and 20 s without an answer: the same plan, by the same
/// commands, the lock read once more for the fault, after its pause.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_lock_whose_read_meets_a_short_fault_goes_all_the_same() {
    for fault in [None, Some(Fault::Status(503)), Some(Fault::Silent)] {
        let (roots, n, _, next) = Roots::left().await;
        let (clock, faults) = (&roots.stand.clock, &roots.stand.google.faults);
        let (before, reads) = (roots.tofu().ran().len(), roots.lock_calls(0).len());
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
            assert_eq!(roots.lock_calls(reads), ["MEDIA"], "{fault:?}");
            clock.advance(pause);
        }
        assert_eq!(container.await.unwrap(), Ok(true), "{fault:?}");
        roots.stand.google.run.end(&next.name, End::Succeeded);
        let requests: &[&str] = match fault {
            None => &["MEDIA", "DELETE"],
            Some(_) => &["MEDIA", "MEDIA", "DELETE"],
        };
        assert_eq!(roots.lock_calls(reads), requests, "{fault:?}");
        assert_eq!(
            roots.commands(before),
            ["init network", "plan network"],
            "{fault:?}"
        );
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
        let (roots, n, dead, next) = Roots::left().await;
        let lock = roots.lock("network");
        let (before, reads) = (roots.tofu().ran().len(), roots.lock_calls(0).len());
        let faults = &roots.stand.google.faults;
        faults.meet(Asked::ToolLock, Fault::Status(status), usize::MAX);
        let returned = Box::pin(repeating(&roots.stand, roots.run(&next))).await;
        assert_eq!(returned, Ok(true), "{status}");
        assert_eq!(roots.lock_calls(reads), vec!["MEDIA"; times], "{status}");
        assert_eq!(
            roots.commands(before),
            ["init network", "plan network"],
            "{status}"
        );
        assert_eq!(roots.lock("network"), lock);
        roots.pass().await;
        let cause = roots.cause(n, "network").await;
        assert!(cause.contains("Error acquiring the state lock"), "{cause}");
        assert!(cause.contains(&owner(&dead)), "{cause}");
    }
}
