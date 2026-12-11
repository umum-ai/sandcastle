//! The renewals of a run of the long-lived roots on Google Cloud
//! (`engineering/gcp-recovery.md#launches-and-leases`) while its Store is slow or faulty: its lease and
//! its start's own record stay fresh, so a pass neither starts it again nor
//! ends it, whatever Cloud Run reports.

use std::time::Duration;

use sandcastle_core::{clock::Clock, ops::LEASE_LIVENESS, roots::keys};
use sandcastle_gcp::{
    double::{
        faults::Asked,
        run::{End, Ran},
    },
    storage::SILENCE,
};

use crate::gcp_world::{
    roots_faults::{DOWN, PAUSE, REPEATS},
    roots_kinds::{Due, Kind},
    roots_locks::key,
};

/// Both records of `ran` were renewed after `begun`, and lately.
async fn renewed(due: &Due, ran: &Ran, begun: u64) {
    let own = format!("{}{}", keys::ROOT_STARTS, key(ran));
    let records = || [due.record(ran).unwrap(), due.roots.stored(&own)];
    let at = || records().map(|r| r["renewed"].as_u64().unwrap());
    while at().iter().any(|at| *at <= begun) {
        tokio::task::yield_now().await;
    }
    let now = due.roots.stand.clock.now();
    for at in at() {
        assert!(now < Duration::from_secs(at) + LEASE_LIVENESS, "{at}");
    }
}

/// The upload of a plan file goes on for 100 s, its answer coming piece by
/// piece.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_renewals_go_on_while_a_plan_file_is_uploaded_for_long() {
    let (due, ran) = Due::launched(Kind::Plan).await;
    let (roots, stand) = (&due.roots, &due.roots.stand);
    let written = Asked::Wrote(keys::PLANS);
    let upload = stand.google.faults.slowly(written);
    let container = roots.start(&ran);
    stand.google.faults.until(written, 1).await;
    stand.google.run.cancel(&ran.name);
    let begun = stand.clock.now().as_secs();
    for _ in 0..2 {
        stand.clock.until_limited_anew(SILENCE).await;
        stand.clock.advance(Duration::from_secs(45));
        upload.send(()).unwrap();
    }
    stand.clock.until_limited_anew(SILENCE).await;
    stand.clock.advance(Duration::from_secs(10));
    renewed(&due, &ran, begun).await;
    let lines = roots.pass().await;
    assert!(!lines.iter().any(|l| l.contains(" dead")), "{lines:#?}");
    assert_eq!(due.executions().len(), 1);

    drop(upload);
    assert_eq!(container.await.unwrap(), Ok(true));
    roots.pass().await;
    assert_eq!(due.states().await, due.done());
    assert_eq!(due.executions(), [ran]);
}

/// The read of a saved plan is asked again for 155 s.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_renewals_go_on_while_an_apply_waits_its_store_out() {
    let (due, ran) = Due::launched(Kind::Apply).await;
    let (roots, stand) = (&due.roots, &due.roots.stand);
    let read = Asked::Read(keys::PLANS);
    stand.google.faults.meet(read, DOWN, 5);
    let container = roots.start(&ran);
    stand.clock.until_sleeping_for(PAUSE).await;
    stand.google.run.cancel(&ran.name);
    let begun = stand.clock.now().as_secs();
    roots.seconds_of(100, 2).await;
    renewed(&due, &ran, begun).await;
    roots.pass().await;
    assert_eq!(due.states().await, ["network: applying"]);
    let (returned, at) = roots.timed(read, 2, container).await;
    assert_eq!(returned.unwrap(), Ok(true));
    assert_eq!(at, [REPEATS[5] - 100]);
    stand.google.run.end(&ran.name, End::Succeeded);
    roots.pass().await;
    assert_eq!(due.states().await, due.done());
}
