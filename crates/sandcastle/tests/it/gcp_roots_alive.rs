//! The question a run of the long-lived roots asks Cloud Run before it
//! takes its lease, whether it lives itself (`engineering/gcp-recovery.md#launches-and-leases`), for each
//! kind of run: a fault that passes costs nothing; one not answered leaves
//! the lease free, runs no tool and makes the start a dead one; and no lease
//! is taken on an answer from before a pause.

use sandcastle_core::clock::Clock;
use sandcastle_gcp::double::{
    faults::{Asked, Fault},
    run::End,
};
use serde_json::Value;

use crate::gcp_world::{
    roots_faults::{DOWN, PAUSE, REPEATS},
    roots_kinds::{Due, Kind},
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_alive_asked_again_after_a_short_fault_costs_the_run_nothing() {
    for kind in Kind::ALL {
        let (due, ran) = Due::launched(kind).await;
        let (roots, stand) = (&due.roots, &due.roots.stand);
        let before = (roots.tofu().ran().len(), roots.requests(Asked::Execution));
        stand.google.faults.meet(Asked::Execution, DOWN, 1);
        let container = roots.start(&ran);
        stand.clock.until_sleeping_for(PAUSE).await;
        assert_eq!(roots.requests(Asked::Execution), before.1 + 1, "{kind:?}");
        assert!(roots.commands(before.0).is_empty(), "{kind:?}");
        stand.clock.advance(PAUSE);
        assert_eq!(container.await.unwrap(), Ok(true), "{kind:?}");
        assert_eq!(roots.requests(Asked::Execution), before.1 + 2, "{kind:?}");
        stand.google.run.end(&ran.name, End::Succeeded);
        let commands = roots.commands(before.0);
        let expected: &[&str] = match kind {
            Kind::Plan => &["init network", "plan network"],
            Kind::Apply => &["init network", "apply network"],
            Kind::Drift => &[
                "init network",
                "plan network",
                "init app",
                "plan app",
                "init dns",
                "plan dns",
            ],
        };
        assert_eq!(commands, expected, "{kind:?}");
        roots.pass().await;
        assert_eq!(due.states().await, due.done());
        assert_eq!(due.executions(), [ran]);
    }
}

/// A refusal is asked once, a fault that stays six times; the Store's own
/// waiting adds no further three minutes to either.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_alive_not_answered_takes_no_lease_and_makes_a_dead_start() {
    for kind in Kind::ALL {
        for (fault, times) in [(Fault::Status(403), &REPEATS[..1]), (DOWN, &REPEATS)] {
            let (due, ran) = Due::launched(kind).await;
            let (roots, stand) = (&due.roots, &due.roots.stand);
            let (before, began) = (roots.tofu().ran().len(), stand.clock.now());
            let faults = &stand.google.faults;
            faults.meet(Asked::Execution, fault, usize::MAX);
            let container = roots.start(&ran);
            let (returned, at) = roots.timed(Asked::Execution, 1, container).await;
            let error = returned.unwrap().unwrap_err();
            stand.google.run.end(&ran.name, End::Failed);
            assert!(error.contains("whether this execution, "), "{error}");
            assert_eq!(at, times, "{kind:?} {fault:?}");
            let took = stand.clock.now().checked_sub(began).unwrap().as_secs();
            assert_eq!(Some(&took), times.last(), "{kind:?} {fault:?}");
            assert!(roots.commands(before).is_empty(), "{kind:?} {fault:?}");
            let record = due.record(&ran).unwrap_or_default();
            assert_eq!(record["execution"], Value::Null, "{kind:?} {fault:?}");
            faults.meet(Asked::Execution, fault, 0);
            due.dead().await;
        }
    }
}

/// The write of the lease fails before it is made, and Cloud Run, which
/// said that the execution lives, reports it cancelled in the pause: no pass
/// saw that, and the run takes no lease.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_alive_is_asked_anew_before_a_lease_not_written_is() {
    for kind in [Kind::Apply, Kind::Drift] {
        let (due, ran) = Due::launched(kind).await;
        let (roots, stand) = (&due.roots, &due.roots.stand);
        let (before, asked) = (due.record(&ran), roots.requests(Asked::Execution));
        let commands = roots.tofu().ran().len();
        let write = Asked::Put(kind.records());
        stand.google.faults.meet(write, DOWN, 1);
        let container = roots.start(&ran);
        stand.clock.until_sleeping_for(PAUSE).await;
        assert_eq!(roots.requests(write), 1, "{kind:?}");
        stand.google.run.cancel(&ran.name);
        stand.clock.advance(PAUSE);
        assert_eq!(container.await.unwrap(), Ok(false), "{kind:?}");
        assert_eq!(roots.requests(Asked::Execution), asked + 2, "{kind:?}");
        assert_eq!(roots.requests(write), 1, "{kind:?}");
        assert_eq!(due.record(&ran), before, "{kind:?}");
        assert!(roots.commands(commands).is_empty(), "{kind:?}");
    }
}
