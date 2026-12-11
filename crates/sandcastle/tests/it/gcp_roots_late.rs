//! A late container of a run of the long-lived roots
//! (`engineering/gcp-recovery.md#launches-and-leases`), for each kind of run: Cloud Run may report an
//! execution cancelled and start its container still. It takes no lease and
//! runs nothing, whether a pass saw the report or not; a healthy one takes
//! its lease, and one that holds it and renews it goes on, whatever Cloud
//! Run reports.

use sandcastle_core::ops::{LEASE_LIVENESS, LEASE_RENEW};
use sandcastle_gcp::double::run::{Pause, Ran};

use crate::gcp_world::{
    roots::ROOTS_JOB,
    roots_kinds::{Due, Kind},
};

/// Runs the late container of `ran`: it takes nothing, runs no tool and
/// writes nothing.
async fn fenced(due: &Due, ran: &Ran) {
    let roots = &due.roots;
    let before = (
        roots.touched(),
        roots.tofu().ran().len(),
        roots.passes().len(),
    );
    let returned = roots.stand.root_container(ran).await;
    assert_eq!(returned, Ok(false), "{:?}", due.kind);
    let after = (
        roots.touched(),
        roots.tofu().ran().len(),
        roots.passes().len(),
    );
    assert_eq!(
        after, before,
        "{:?}: the late container wrote, ran or launched a pass",
        due.kind
    );
}

/// Reported cancelled, the container starts before any pass saw it: its
/// launch key still is the record's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_late_container_before_any_pass_saw_it_cancelled_runs_nothing() {
    for kind in Kind::ALL {
        let (due, ran) = Due::launched(kind).await;
        due.roots.stand.google.run.cancel(&ran.name);
        fenced(&due, &ran).await;
    }
}

/// It starts after a pass replaced its start (a plan run's) or ended its
/// run (an apply's, a drift plan's).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_late_container_of_a_start_replaced_or_ended_runs_nothing() {
    for kind in Kind::ALL {
        let (due, ran) = Due::launched(kind).await;
        due.roots.stand.google.run.cancel(&ran.name);
        due.roots.pass().await;
        let starts = due.executions().len();
        assert_eq!(starts, if kind == Kind::Plan { 2 } else { 1 }, "{kind:?}");
        fenced(&due, &ran).await;
        if kind == Kind::Plan {
            // its successor is healthy: it takes the lease and does the work
            let next = due.executions().pop().unwrap();
            assert_eq!(due.roots.run(&next).await, Ok(true));
            due.roots.pass().await;
            assert_eq!(due.states().await, due.done());
            fenced(&due, &ran).await;
        }
    }
}

/// An execution Cloud Run makes late, of a request lost whose start a pass
/// replaced or ended after the grace: alive itself, it is fenced by its
/// launch key alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_late_execution_of_a_start_given_up_runs_nothing() {
    for kind in Kind::ALL {
        let due = Due::new(kind).await;
        let run = &due.roots.stand.google.run;
        let lost = Pause::Lost {
            created: false,
            then: 0,
        };
        run.pause_runs_of(ROOTS_JOB, lost);
        due.roots.pass().await;
        due.roots.stand.clock.advance(LEASE_LIVENESS);
        due.roots.pass().await;
        let late = run.land();
        assert!(run.running(&late.name));
        fenced(&due, &late).await;
    }
}

/// A container that took its lease and is in its tool when Cloud Run
/// reports it cancelled: renewing, it is neither replaced nor ended, and
/// its outcome is published.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_late_report_leaves_a_container_that_renews_its_lease_to_go_on() {
    for kind in Kind::ALL {
        let (due, ran) = Due::launched(kind).await;
        let (roots, clock) = (&due.roots, &due.roots.stand.clock);
        let verb = if kind == Kind::Apply { "apply" } else { "plan" };
        let held = roots.tofu().hold(verb);
        let container = roots.start(&ran);
        held.reached.await.unwrap();
        roots.stand.google.run.cancel(&ran.name);
        for _ in 0..4 {
            clock.until_sleeping(1).await;
            clock.advance(LEASE_RENEW);
            clock.until_sleeping(1).await;
            let lines = roots.pass().await;
            // a whole word: the process named first is hexadecimal
            assert!(!lines.iter().any(|l| l.contains(" dead")), "{lines:#?}");
        }
        assert_eq!(due.executions(), [ran]);
        held.release.send(()).unwrap();
        assert_eq!(container.await.unwrap(), Ok(true), "{kind:?}");
        let lines = roots.pass().await;
        assert_eq!(due.published(&lines).len(), 1, "{lines:#?}");
        assert_eq!(due.states().await, due.done());
    }
}
