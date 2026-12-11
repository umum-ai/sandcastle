//! Faults of the Store in the runs of the long-lived roots on Google Cloud
//! (`engineering/roots.md#run-recovery`): an apply waits one out from its first read on, no
//! tool starts before the start's own record is there, and a saved plan is
//! applied only by a run that still holds its lease then.

use sandcastle_core::roots::keys;
use sandcastle_gcp::double::{
    faults::{Asked, Fault},
    run::End,
};
use serde_json::json;

use crate::gcp_world::{
    roots::STATES,
    roots_faults::{DOWN, PAUSE, REPEATS},
    roots_kinds::{Due, Kind},
    roots_locks::key,
};

/// The apply's command reads the root run's record before it is a run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_store_failing_an_applys_first_read_costs_it_a_pause() {
    let (due, ran) = Due::launched(Kind::Apply).await;
    let (roots, stand) = (&due.roots, &due.roots.stand);
    let read = Asked::Read(keys::ROOT_RUNS);
    stand.google.faults.meet(read, DOWN, 1);
    let container = roots.start(&ran);
    stand.clock.until_sleeping_for(PAUSE).await;
    assert_eq!(roots.requests(read), 1);
    stand.clock.advance(PAUSE);
    assert_eq!(container.await.unwrap(), Ok(true));
    stand.google.run.end(&ran.name, End::Succeeded);
    roots.pass().await;
    assert_eq!(due.states().await, due.done());
}

/// The first write of the start's own record fails once, not made, or made
/// and its answer lost: a plan run ends there and its next start plans; an
/// apply run and a drift run write it again. It is there when the first
/// tool starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_store_failing_a_starts_own_record_lets_no_tool_start_without_it() {
    let write = (Asked::Put(keys::ROOT_STARTS), DOWN);
    let answer = (Asked::Wrote(keys::ROOT_STARTS), Fault::Closed);
    for kind in Kind::ALL {
        for (asked, fault) in [write, answer] {
            let (due, mut ran) = Due::launched(kind).await;
            let (roots, stand) = (&due.roots, &due.roots.stand);
            // the first `init` makes the state, and is held at that
            for root in ["network", "app", "dns"] {
                let state = format!("{root}/default.tfstate");
                stand.google.remove(STATES, &state);
            }
            let before = roots.tofu().ran().len();
            stand.google.faults.meet(asked, fault, 1);
            let mut container = roots.start(&ran);
            if kind == Kind::Plan {
                (&mut container).await.unwrap().unwrap_err();
                stand.google.run.end(&ran.name, End::Failed);
            } else {
                stand.clock.until_sleeping_for(PAUSE).await;
                assert_eq!(roots.requests(asked), 1, "{kind:?} {asked:?}");
            }
            assert!(roots.commands(before).is_empty(), "{kind:?} {asked:?}");
            let held = roots.tofu().hold("init");
            if kind == Kind::Plan {
                ran = roots.launched("root-run").await;
                container = roots.start(&ran);
            } else {
                stand.clock.advance(PAUSE);
            }
            held.reached.await.unwrap();
            assert_eq!(roots.commands(before).len(), 1, "{kind:?} {asked:?}");
            let start = roots.stored(&format!("{}{}", keys::ROOT_STARTS, key(&ran)));
            assert_eq!(start["execution"], json!(ran.name), "{kind:?} {asked:?}");
            assert!(start["renewed"].is_u64(), "{start}");
            held.release.send(()).unwrap();
            assert_eq!(container.await.unwrap(), Ok(true), "{kind:?} {asked:?}");
            stand.google.run.end(&ran.name, End::Succeeded);
            roots.pass().await;
            assert_eq!(due.states().await, due.done());
        }
    }
}

/// What comes before the tool is asked again for minutes, the read of the
/// lock after `init` or that of the saved plan; the renewals of the lease
/// meanwhile fail, and Cloud Run reports the execution cancelled, so a pass
/// ends the run. The saved plan is not applied, and the end stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_store_ending_an_apply_before_its_tool_keeps_the_plan_unapplied() {
    for asked in [Asked::ToolLock, Asked::Read(keys::PLANS)] {
        let (due, ran) = Due::launched(Kind::Apply).await;
        let (roots, google) = (&due.roots, &due.roots.stand.google);
        let state = google.object(STATES, "network/default.tfstate");
        let before = roots.tofu().ran().len();
        google.faults.meet(asked, DOWN, 5);
        let container = roots.start(&ran);
        roots.stand.clock.until_sleeping_for(PAUSE).await;
        let renewal = Asked::Put(keys::APPLY_RUNS);
        google.faults.meet(renewal, DOWN, 3);
        google.run.cancel(&ran.name);
        roots.seconds_of(100, 2).await;
        assert_eq!(roots.requests(renewal), 3, "{asked:?}");
        roots.pass().await;
        assert_eq!(due.states().await, ["network: apply_interrupted"]);
        let ended = due.record(&ran);
        assert_eq!(ended.as_ref().unwrap()["ended"], true, "{asked:?}");

        let (returned, at) = roots.timed(asked, 2, container).await;
        assert_eq!(returned.unwrap(), Ok(false), "{asked:?}");
        assert_eq!(at, [REPEATS[5] - 100], "{asked:?}");
        assert_eq!(roots.commands(before), ["init network"], "{asked:?}");
        let now = google.object(STATES, "network/default.tfstate");
        assert_eq!(now, state, "{asked:?}");
        assert_eq!(due.record(&ran), ended, "{asked:?}");
        roots.pass().await;
        assert_eq!(due.states().await, ["network: apply_interrupted"]);
    }
}
