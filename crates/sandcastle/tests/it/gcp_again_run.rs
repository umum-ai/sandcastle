//! Whole stagings on `gcp` settings whose run meets one short fault on each
//! of its reads at Cloud Run and Cloud Logging: the seq ends as without it,
//! with one execution, one start of the migration and one apply, and nothing
//! removed twice. Only the read of the job right after its start is not
//! repeated: the migration fails.

use std::{sync::Arc, time::Duration};

use sandcastle_core::{again::SILENCE, clock::Clock as _, staging::Status};
use sandcastle_gcp::double::{
    faults::{
        Asked::{
            self, Delete, Entries, Execution, Executions, Job, Jobs, MoreEntries, Operation,
            RunJob, Service, Services, Tasks,
        },
        Fault,
    },
    run::{End, Ran},
};
use serde_json::{Value, json};

use crate::{
    gcp_migrations::{
        self, ANOTHERS, MIGRATE, NAME, OWN, drive, driven, held, hold, opened, refused, runs_of,
        unasked, waits,
    },
    gcp_recovery_remnant::late_apply,
    gcp_world::{
        AGENT, CONFIG, JOB, Migrations, Runs, Stand, exchange, rest,
        walk::{last_execution, ready},
    },
};

/// Each of `reads` meets one fault.
fn faulted(stand: &Stand, reads: &[Asked]) {
    for asked in reads {
        (stand.google.faults).meet(*asked, Fault::Status(503), 1);
    }
}

fn times(stand: &Stand, asked: Asked) -> usize {
    let all = stand.google.faults.asked().into_iter();
    all.filter(|a| *a == asked).count()
}

/// The start after a dead one, which recovers the service and the migration
/// job left outside the state: whether the dead one lives, the staging's
/// services and jobs, the one to remove, the removal's operation, and every
/// read of the migration that succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_staging_whose_reads_each_meet_a_short_fault_ends_ready() {
    let stand = Stand::new(CONFIG).await;
    *stand.tofu.migrate.lock().unwrap() = 1;
    stand.google.services.slow();
    let _serve = late_apply(&stand, |_| {}, Runs::Idle).await;
    let second: Ran = runs_of(&stand, JOB).pop().unwrap();
    let applies = stand.tofu.applies.lock().unwrap().len();
    let deletes = times(&stand, Delete);
    let before = stand.google.faults.asked().len();

    let reads = [Services, Jobs, Service, Operation, Job, Executions, Entries];
    faulted(&stand, &reads);
    faulted(&stand, &[Execution]);
    let mut again = 0;
    let tick = || {
        // the migration's own execution, and the job right before its start
        if again == 0 && times(&stand, Executions) == 1 {
            again = 1;
            faulted(&stand, &[Job, Execution]);
        }
    };
    let result = driven(&stand, stand.container(&second), tick).await;
    let result = result.unwrap();
    assert_eq!(result.status, Status::Ready, "{result:?}");

    let asked = stand.google.faults.asked().split_off(before);
    let of = |read| asked.iter().filter(|a| **a == read).count();
    for (read, n) in [
        // the two found left outside, removed once each, then the migration's
        (Services, 2),
        (Jobs, 2),
        (Service, 2),
        (Operation, 2),
        (Job, 6),
        (Executions, 2),
        (RunJob, 1),
        (Execution, 5), // the task timeout, dead holder and migration, with retries
        (Entries, 2),
    ] {
        assert_eq!(of(read), n, "{read:?} in {asked:?}");
    }
    assert_eq!(times(&stand, Delete) - deletes, 2);
    assert_eq!(stand.tofu.applies.lock().unwrap().len(), applies + 1);
    assert_eq!(runs_of(&stand, MIGRATE).len(), 1);
    assert_eq!(last_execution(&stand), second.name);
}

/// The reads made of a failed migration alone: the same code, the same
/// output.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_migration_whose_reads_each_meet_a_short_fault_ends_the_same() {
    let mut ends = Vec::new();
    for reads in [&[][..], &[Tasks, Entries, MoreEntries]] {
        let (stand, serve) = gcp_migrations::stand(1).await;
        stand.google.logging.search();
        hold(&stand, &serve, Migrations::Hold).await;
        let ran = stand.migration().await;
        let line = "ERROR: relation \"greetings\" already exists";
        let now = stand.clock.now();
        let job = gcp_migrations::SHORT;
        stand.google.logging.line(job, &ran.name, line, now);
        faulted(&stand, reads);
        stand.google.run.end(&ran.name, End::Exited(3));
        let result = drive(&stand).await.result.unwrap();
        assert_eq!(result.status, Status::Failed, "{result:?}");
        let error = result.error.unwrap();
        let full = opened(&serve, &error.links[0]).await;
        assert!(full.starts_with(line), "{full}");
        assert_eq!(times(&stand, Tasks), 1 + usize::from(!reads.is_empty()));
        assert_eq!(runs_of(&stand, MIGRATE).len(), 1);
        // the two creates', and the approval of the first
        assert_eq!(runs_of(&stand, JOB).len(), 3);
        ends.push((error.step, error.message, error.excerpt, full));
    }
    assert!(ends[0].1.ends_with("exited with code 3"), "{ends:?}");
    assert_eq!(ends[0], ends[1]);
}

/// The listing after a destroy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_destroy_whose_reads_each_meet_a_short_fault_ends_destroyed() {
    let (stand, serve) = gcp_migrations::stand(1).await;
    ready(&stand, &serve, NAME, json!({})).await;
    let listed = times(&stand, Services);
    let launched = runs_of(&stand, JOB).len();
    faulted(&stand, &[Services, Jobs]);
    let agent = exchange(&serve.router, AGENT).await;
    let path = format!("/v1/stagings/{NAME}");
    let (status, handle) = rest(&serve.router, "DELETE", &path, &agent, Value::Null).await;
    assert_eq!(status, 200, "{handle}");
    let result = drive(&stand).await.result.unwrap();
    assert_eq!(result.status, Status::Destroyed, "{result:?}");
    assert_eq!(times(&stand, Services), listed + 2);
    assert_eq!(runs_of(&stand, JOB).len(), launched + 1);
}

/// The job is another staging's at its start, the one read of it after the
/// start fails or stays silent for 20 s, and its labels are put back then: the
/// read is not repeated, the execution is awaited all the same, and only then
/// the migration fails, as not confirmed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_migration_whose_job_cannot_be_read_again_fails_once_its_execution_ended() {
    for fault in [Fault::Status(503), Fault::Silent] {
        let (stand, serve) = gcp_migrations::stand(1).await;
        let google = Arc::downgrade(&stand.google);
        stand.google.run.before_run(MIGRATE, move |runs| {
            runs.relabel(MIGRATE, &ANOTHERS);
            google.upgrade().unwrap().faults.meet(Job, fault, 1);
        });
        let ran = held(&stand, &serve).await;
        if matches!(fault, Fault::Silent) {
            // three of the staging `warm`, then its own, the third held back
            stand.google.faults.until(Job, 6).await;
            stand.clock.until_limited().await;
            stand.clock.advance(SILENCE);
        }
        let clock = &stand.clock;
        clock.until_sleeping_within(Duration::from_secs(1)).await;
        stand.google.run.relabel(MIGRATE, &OWN);
        waits(&stand, &serve, 1, &ran).await;
        stand.google.run.end(&ran.name, End::Succeeded);
        let result = drive(&stand).await.result.unwrap();
        refused(&result, "could not be confirmed");
        unasked(&stand, &ran);
        assert_eq!(times(&stand, Job), 6, "{fault:?}");
        assert_eq!(runs_of(&stand, MIGRATE), [ran]);
    }
}
