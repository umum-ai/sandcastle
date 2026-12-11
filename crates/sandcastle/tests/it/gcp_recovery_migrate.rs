//! A converge execution killed mid-migration on `gcp` settings
//! (`engineering/gcp-recovery.md`): once Cloud Run accepted its `jobs.run`, its
//! answer held (never read), once the execution it read shows running, or
//! while it awaits the execution of a job it found changed.
//! The next pass counts it dead and starts the seq again; that start finds
//! the migration's execution on Cloud Run with no record of Sandcastle's own
//! and awaits it to its end before it runs the job again: never two
//! executions at once, and the seq ends `ready`.

use std::{sync::Arc, time::Duration};

use sandcastle_core::staging::Status;
use sandcastle_gcp::double::run::{End, Pause};

use crate::{
    gcp_migrations::{MIGRATE, NAME, drive, hold, runs_of, stand},
    gcp_world::{
        Migrations, Stand,
        walk::{last_execution, pass, restarted},
    },
};

/// The converge execution of `NAME` cancelled, its run stopped where it is;
/// the next pass restarts the seq, whose start awaits the first migration's
/// execution (only it exists while it runs), which then succeeds: the seq
/// ends `ready`, the job run once more after it.
async fn recovers(stand: &Arc<Stand>) {
    let first = runs_of(stand, MIGRATE);
    let [migration] = first.as_slice() else {
        panic!("{first:?}")
    };
    assert!(stand.google.run.running(&migration.name));
    let dead = last_execution(stand);
    stand.cancel(&dead).await;
    *stand.migrations.lock().unwrap() = Migrations::Succeed;
    let lines = pass(stand).await;
    assert!(restarted(&lines, NAME, 1, &dead, 2), "{lines:#?}");
    // the new start awaits it: nothing else of the job runs meanwhile
    for _ in 0..3 {
        stand
            .clock
            .until_sleeping_within(Duration::from_secs(1))
            .await;
        assert_eq!(runs_of(stand, MIGRATE).len(), 1);
        stand.clock.advance(Duration::from_secs(1));
    }
    stand.google.run.end(&migration.name, End::Succeeded);
    let ended = drive(stand).await;
    let result = ended.result.unwrap();
    assert_eq!(
        (result.seq, result.status),
        (1, Status::Ready),
        "{result:?}"
    );
    let runs = runs_of(stand, MIGRATE);
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(!stand.google.run.running(&runs[1].name));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn killed_once_cloud_run_accepted_the_run_its_answer_held() {
    let (stand, serve) = stand(1).await;
    stand.google.run.pause_runs_of(MIGRATE, Pause::After);
    hold(&stand, &serve, Migrations::Hold).await;
    stand.google.run.paused().await;
    recovers(&stand).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn killed_once_the_execution_shows_running() {
    let (stand, serve) = stand(1).await;
    hold(&stand, &serve, Migrations::Hold).await;
    stand.migration().await;
    // the run answered: the execution awaited on the clock
    stand
        .clock
        .until_sleeping_within(Duration::from_secs(1))
        .await;
    recovers(&stand).await;
}

/// The job changed right before its start, which the converge saw right after
/// it and did not record: the next start checks the job as it is now.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn killed_while_it_awaits_the_execution_of_a_job_found_changed() {
    let (stand, serve) = stand(1).await;
    (stand.google.run).before_run(MIGRATE, |runs| runs.change(MIGRATE));
    hold(&stand, &serve, Migrations::Hold).await;
    stand.migration().await;
    // it read the job again before its first wait on the clock
    stand
        .clock
        .until_sleeping_within(Duration::from_secs(1))
        .await;
    recovers(&stand).await;
}
