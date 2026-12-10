//! A launch of a run of the long-lived roots whose end its launcher never
//! saw (`docs/gcp-roots.md`), for each kind of run: killed before Cloud Run
//! made the execution, it began nothing; killed after, or alive with its
//! answer lost, its execution is found in the roots job by its launch key,
//! no other is started, and its outcome is published once.

use std::time::Duration;

use sandcastle_core::ops::LEASE_LIVENESS;
use sandcastle_gcp::{
    double::run::{End, Pause, Ran},
    process::TTL,
};

use crate::gcp_world::{
    roots::ROOTS_JOB,
    roots_kinds::{Due, Kind},
};

/// A pass whose launch of the run is held at `pause`, killed there: its
/// process record stays until it expires.
async fn killed(due: &Due, pause: Pause) {
    let run = &due.roots.stand.google.run;
    run.pause_runs_of(ROOTS_JOB, pause);
    let launcher = due.roots.passing();
    run.paused().await;
    launcher.abort();
    let _ = launcher.await;
}

/// The run's one execution, alive: passes start no other; its container
/// then runs, and of the passes after it one publishes its outcome.
async fn found_and_published_once(due: &Due) {
    for _ in 0..2 {
        let lines = due.roots.pass().await;
        assert!(due.published(&lines).is_empty(), "{lines:#?}");
    }
    let [ran]: [Ran; 1] = due.executions().try_into().unwrap();
    assert_eq!(due.roots.run(&ran).await, Ok(true), "{:?}", due.kind);
    let mut published = Vec::new();
    for _ in 0..3 {
        published.extend(due.published(&due.roots.pass().await));
    }
    assert_eq!(published.len(), 1, "{published:#?}");
    assert_eq!(due.states().await, due.done());
    assert_eq!(due.executions(), [ran]);
}

/// The run's start is lost, and a pass finds it so: a plan run is started
/// again, an apply run and a drift run end, their roots without an outcome.
async fn dead(due: &Due) {
    let before = due.executions().len();
    due.roots.pass().await;
    let again = due.executions().split_off(before);
    match due.kind {
        Kind::Plan => {
            let [again] = again.try_into().unwrap();
            assert_eq!(due.roots.run(&again).await, Ok(true));
            due.roots.pass().await;
            assert_eq!(due.states().await, due.done());
        }
        Kind::Apply => {
            assert!(again.is_empty(), "{again:#?}");
            assert_eq!(due.states().await, ["network: apply_interrupted"]);
        }
        Kind::Drift => {
            assert!(again.is_empty(), "{again:#?}");
            let failed = ["app: failed", "dns: failed", "network: failed"];
            assert_eq!(due.states().await, failed);
        }
    }
}

/// The launcher dead before Cloud Run made the execution: waited for while
/// its process record lasts, then its start is lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_launch_killed_before_the_execution_is_lost_with_its_launcher() {
    for kind in Kind::ALL {
        let due = Due::new(kind).await;
        killed(&due, Pause::Before).await;
        due.roots.pass().await;
        assert!(due.executions().is_empty(), "{kind:?}");
        due.roots.stand.clock.advance(TTL + Duration::from_secs(1));
        dead(&due).await;
    }
}

/// The launcher dead after Cloud Run made the execution, before it was
/// recorded: it is found by its key.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_launch_killed_after_the_execution_is_found_by_its_key() {
    for kind in Kind::ALL {
        let due = Due::new(kind).await;
        killed(&due, Pause::After).await;
        due.roots.stand.clock.advance(TTL + Duration::from_secs(1));
        found_and_published_once(&due).await;
    }
}

/// The request dropped by a launcher that lives on: the execution is found
/// all the same, and one that ends without its work is dead at once, not at
/// its launcher's death.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_launch_dropped_by_a_live_launcher_is_settled_by_its_key() {
    for kind in Kind::ALL {
        let due = Due::new(kind).await;
        killed(&due, Pause::After).await;
        due.roots.pass().await;
        let [ran]: [Ran; 1] = due.executions().try_into().unwrap();
        due.roots.stand.google.run.end(&ran.name, End::Cancelled);
        dead(&due).await;
    }
}

/// The launcher lives and the answer of its request is lost, the execution
/// made: found at once; or, Cloud Run answering nothing more, by a later
/// pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_launch_whose_answer_was_lost_is_found_by_its_key() {
    for kind in Kind::ALL {
        for then in [0, 1] {
            let due = Due::new(kind).await;
            let lost = Pause::Lost {
                created: true,
                then,
            };
            due.roots.stand.google.run.pause_runs_of(ROOTS_JOB, lost);
            let lines = due.roots.pass().await;
            let told = lines.iter().any(|l| l.contains("started the"));
            assert_eq!(told, then == 0, "{kind:?}: {lines:#?}");
            found_and_published_once(&due).await;
        }
    }
}

/// The answer lost and no execution made: none is known for the grace,
/// though the launcher lives, and only after it the start is lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_launch_never_taken_is_lost_after_the_grace() {
    for kind in Kind::ALL {
        let due = Due::new(kind).await;
        let lost = Pause::Lost {
            created: false,
            then: 0,
        };
        let stand = &due.roots.stand;
        stand.google.run.pause_runs_of(ROOTS_JOB, lost);
        due.roots.pass().await;
        stand
            .clock
            .advance(LEASE_LIVENESS.checked_sub(Duration::from_secs(1)).unwrap());
        due.roots.pass().await;
        assert!(due.executions().is_empty(), "{kind:?}");
        stand.clock.advance(Duration::from_secs(1));
        dead(&due).await;
    }
}
