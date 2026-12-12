//! Launches on `gcp` settings, each process (`serve`, `reconcile`) its own
//! `Ops` and identity over one Store and the Cloud Run double, the clock
//! moved by the test: a launcher stopped between its claim and its record
//! (a fault-injection point, or its run request held by the double) is
//! killed by aborting its task, and is dead once its process record expires
//! unrenewed; another process's pass then takes its claim over. Executions
//! here run nothing unless the test says.

use std::{sync::Arc, time::Duration};

use axum::Router;
use sandcastle::gcp::Execution;
use sandcastle_core::faults::Faults;
use sandcastle_gcp::{
    double::run::{End, Pause},
    executor::{REPOS_VAR, TOKEN_VAR},
    process::TTL,
};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::gcp_world::{AGENT, CONFIG, Runs, Stand, exchange, rest};

const NAME: &str = "first";

/// A stand whose executions run nothing, and `serve` on it with `faults`.
async fn stand(faults: Faults) -> (Arc<Stand>, crate::gcp_world::Serve) {
    let stand = Stand::new(CONFIG).await;
    stand.runs(Runs::Idle);
    let serve = stand.serve(faults);
    (stand, serve)
}

/// The create of [`NAME`] over `router`, on a task of its own: the
/// launcher a test kills by aborting it.
async fn create(router: &Router) -> JoinHandle<(u16, Value)> {
    let (router, agent) = (router.clone(), exchange(router, AGENT).await);
    tokio::spawn(async move {
        rest(
            &router,
            "POST",
            "/v1/stagings",
            &agent,
            json!({"name": NAME}),
        )
        .await
    })
}

/// One pass of another process, begun now: its lines.
async fn pass(stand: &Stand) -> Vec<String> {
    let started = stand.start();
    sandcastle_server::reconcile(&started.ops).await
}

/// Whether `lines` hold a line about seq 1.
fn about(lines: &[String]) -> Vec<&String> {
    lines
        .iter()
        .filter(|l| l.starts_with("first seq 1"))
        .collect()
}

/// The launch claimed and not recorded is left alone while its launcher
/// renews its record; once that record expired, the live execution it
/// launched is recorded, never launched again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_launch_held_before_its_record_waits_for_its_launcher_then_is_recorded() {
    let faults = Faults::new();
    let reached = faults.arm("after-launch");
    let (stand, serve) = stand(faults).await;
    let launcher = create(&serve.router).await;
    reached.await.unwrap();
    assert_eq!(stand.journal(NAME)["lease"]["holder"], Value::Null);

    let lines = pass(&stand).await;
    assert!(about(&lines).is_empty(), "{lines:#?}");
    stand
        .clock
        .advance(TTL.checked_sub(Duration::from_secs(1)).unwrap());
    serve.process.renew().unwrap();
    stand
        .clock
        .advance(TTL.checked_sub(Duration::from_secs(1)).unwrap());
    let lines = pass(&stand).await;
    assert!(about(&lines).is_empty(), "{lines:#?}");
    assert_eq!(stand.google.run.executions().len(), 1);

    stand.clock.advance(Duration::from_secs(2));
    let lines = pass(&stand).await;
    let id = stand.google.run.executions()[0].name.clone();
    let recorded = format!(
        "first seq 1: recorded the live execution {id} of start 1, which its dead launcher had not"
    );
    assert_eq!(about(&lines), [&recorded], "{lines:#?}");
    assert_eq!(stand.google.run.executions().len(), 1);
    assert_eq!(stand.journal(NAME)["lease"]["holder"], json!(id));
    launcher.abort();
}

/// A launcher dead between its claim and its launch began nothing: the
/// same start is launched again, uncounted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_launch_that_never_began_is_launched_again_as_the_same_start() {
    let faults = Faults::new();
    let reached = faults.arm("after-claim");
    let (stand, serve) = stand(faults).await;
    let launcher = create(&serve.router).await;
    reached.await.unwrap();
    launcher.abort();
    stand.clock.advance(TTL + Duration::from_secs(1));

    let lines = pass(&stand).await;
    let again = "first seq 1: start 1 was never launched; launched start 1";
    assert_eq!(about(&lines), [again], "{lines:#?}");
    let runs = stand.google.run.executions();
    let [ran] = runs.as_slice() else {
        panic!("{runs:?}")
    };
    let lease = &stand.journal(NAME)["lease"];
    assert_eq!(
        (&lease["start"], &lease["holder"]),
        (&json!(1), &json!(ran.name))
    );
}

/// A launcher dead after marking its launch, its run request never
/// creating the execution: the launch is lost, its start used, and the next
/// start launched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_marked_launch_with_no_execution_is_lost_and_the_next_start_launched() {
    let (stand, serve) = stand(Faults::default()).await;
    stand.google.run.pause_runs(Pause::Before);
    let launcher = create(&serve.router).await;
    stand.google.run.paused().await;
    launcher.abort();
    let key = stand.journal(NAME)["lease"]["key"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        stand
            .google
            .object("store", &format!("launches/{key}"))
            .unwrap()
            .1,
        b"{}"
    );
    stand.clock.advance(TTL + Duration::from_secs(1));

    let lines = pass(&stand).await;
    let lost = "first seq 1: start 1 was lost before anyone recorded it; launched start 2";
    assert_eq!(about(&lines), [lost], "{lines:#?}");
    assert_eq!(stand.google.run.executions().len(), 1);
    assert_eq!(stand.journal(NAME)["lease"]["start"], json!(2));
}

/// A live execution keeps its lease; once it ended, its lease is replaced
/// by the next start.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dead_executions_lease_is_replaced_and_a_live_ones_is_not() {
    let (stand, serve) = stand(Faults::default()).await;
    let (status, handle) = create(&serve.router).await.await.unwrap();
    assert_eq!(status, 200, "{handle}");
    let id = stand.google.run.executions()[0].name.clone();
    assert_eq!(stand.journal(NAME)["lease"]["holder"], json!(id));

    let lines = pass(&stand).await;
    assert!(about(&lines).is_empty(), "{lines:#?}");
    assert_eq!(stand.google.run.executions().len(), 1);

    stand.google.run.end(&id, End::Failed);
    let lines = pass(&stand).await;
    let replaced = format!("first seq 1: holder {id} of start 1 is dead; launched start 2");
    assert_eq!(about(&lines), [&replaced], "{lines:#?}");
    assert_eq!(stand.google.run.executions().len(), 2);
}

/// `serve` replaced in the same revision while its run request was in
/// flight (the execution created, its answer never read): the new `serve`
/// is another identity, and once the old one's record expired it records
/// the live execution, launching nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replaced_serves_unrecorded_launch_is_recorded_by_its_successor() {
    let (stand, old) = stand(Faults::default()).await;
    stand.google.run.pause_runs(Pause::After);
    let launcher = create(&old.router).await;
    stand.google.run.paused().await;
    launcher.abort();
    stand.clock.advance(TTL + Duration::from_secs(1));

    let new = stand.serve(Faults::default());
    assert_ne!(new.ops.me, old.ops.me);
    assert!(new.ops.me.starts_with("process."), "{}", new.ops.me);
    let lines = sandcastle_server::reconcile(&new.ops).await;
    let id = stand.google.run.executions()[0].name.clone();
    let recorded = format!(
        "first seq 1: recorded the live execution {id} of start 1, which its dead launcher had not"
    );
    assert_eq!(about(&lines), [&recorded], "{lines:#?}");
    assert_eq!(stand.google.run.executions().len(), 1);
    assert_eq!(stand.journal(NAME)["lease"]["holder"], json!(id));
}

/// An execution runs under the identity its launch recorded: as another,
/// `converge` is refused the lease.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn converge_takes_the_lease_as_the_recorded_execution_only() {
    let (stand, serve) = stand(Faults::default()).await;
    let (status, handle) = create(&serve.router).await.await.unwrap();
    assert_eq!(status, 200, "{handle}");
    let ran = stand.google.run.executions()[0].clone();
    let execution = |id: &str| Execution {
        id: id.into(),
        soft_timeout: Duration::from_mins(50),
        token: ran.env.get(TOKEN_VAR).cloned(),
        repos: ran.env[REPOS_VAR].split(' ').map(str::to_owned).collect(),
        launch: ran.args[ran.args.iter().position(|a| a == "--launch").unwrap() + 1].clone(),
    };
    let (settings, world) = (stand.execution_settings(), stand.world());

    let other = sandcastle::gcp::converge(
        settings.clone(),
        &world,
        execution("converge-other"),
        NAME,
        1,
    );
    let refused = format!("{:#}", other.await.unwrap_err());
    let held = format!("staging {NAME}: the execution {} holds the lease", ran.name);
    assert!(refused.contains(&held), "{refused}");

    let result = sandcastle::gcp::converge(settings, &world, execution(&ran.name), NAME, 1);
    let result = result.await.unwrap();
    assert_eq!(
        result.status,
        sandcastle_core::staging::Status::AwaitingApproval,
        "{result:?}"
    );
}
