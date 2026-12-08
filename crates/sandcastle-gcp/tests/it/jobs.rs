//! The `Jobs` on Cloud Run jobs against the double: how long a failed
//! execution's output is read again.

use std::{sync::Arc, time::Duration};

use sandcastle_core::{
    clock::{Clock, ManualClock},
    providers::{Exit, Jobs},
};
use sandcastle_gcp::{
    Endpoints,
    credentials::Credentials,
    double::{Google, run::End},
    jobs::{CloudRunJobs, view},
};

const JOB: &str = "projects/p/locations/europe-west1/jobs/migrate";

/// A failed execution seen ended only 52 s after its `completionTime`, its
/// output growing by a line a second: read again every 5 s, and last at
/// 2 minutes after its `completionTime`, never later (the last wait cut
/// short to end there), whenever its end was seen.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_executions_output_is_read_until_two_minutes_after_its_completion_time() {
    let google = Arc::new(Google::default());
    let labels = [("sandcastle", "demo"), ("sandcastle-instance", "sc")];
    google
        .run
        .labelled_job(JOB, &labels, "deployer", Duration::ZERO, 1);
    google.logging.view(&view("p", "sc"));
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    google.run.clock(clock.clone());
    google.logging.clock(clock.clone());
    let credentials = Arc::new(Credentials::metadata(&base, clock.clone()));
    let jobs = CloudRunJobs::new(
        &Endpoints::all(&base),
        ("p", "europe-west1"),
        "sc",
        credentials,
        clock.clone(),
    );
    let mut run = tokio::spawn(async move { jobs.run("demo", "migrate").await });

    clock.until_sleeping(1).await;
    let [ran] = &google.run.executions()[..] else {
        panic!("{:?}", google.run.executions())
    };
    let ended = clock.now();
    for second in 0..=200 {
        let at = ended + Duration::from_secs(second);
        let line = format!("line {second}");
        google.logging.line("migrate", &ran.name, &line, at);
    }
    google.run.end(&ran.name, End::Exited(1));
    clock.advance(Duration::from_secs(52));
    let ran = loop {
        tokio::select! {
            biased;
            ran = &mut run => break ran.unwrap().unwrap(),
            () = clock.until_sleeping(1) => clock.advance(Duration::from_secs(1)),
        }
    };
    assert_eq!(ran.exit, Exit::Code(1));
    let lines: Vec<&str> = ran.output.lines().collect();
    let [.., last, uri] = lines[..] else {
        panic!("{}", ran.output)
    };
    assert_eq!(last, "line 120", "{}", ran.output);
    assert!(uri.contains("logs/viewer?execution="), "{uri}");
    let reads = google.logging.requests().len();
    // at 52 s, 57 s, … 117 s, then 120 s
    assert_eq!(reads, 15);
}
