//! The `Jobs` on Cloud Run jobs against the double: how long a failed
//! execution's output is read again; and the double's own `jobs.run`.

use std::{sync::Arc, time::Duration};

use reqwest::Method;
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
use serde_json::{Value, json};

const JOB: &str = "projects/p/locations/europe-west1/jobs/migrate";

/// A failed execution seen ended only 52 s after its `completionTime`, its
/// output growing by a line a second: read again every 5 s, and last at
/// 2 minutes after its `completionTime`, never later (the last wait cut
/// short to end there), whenever its end was seen.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_executions_output_is_read_until_two_minutes_after_its_completion_time() {
    let (last, reads) = read_failed(None).await;
    assert_eq!(last, "line 120");
    // at 52 s, 57 s, … 117 s, then 120 s
    assert_eq!(reads, 15);
}

/// The same, its last wait (117 s to 120 s) woken late at 130 s: the read
/// of 117 s is kept, and nothing is read past the 2 minutes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_wake_past_two_minutes_reads_no_more() {
    let (last, reads) = read_failed(Some(117)).await;
    assert_eq!(last, "line 117");
    assert_eq!(reads, 14);
}

/// Runs a job whose execution fails, the clock moving a second at each
/// wait, or 13 s at the wait that starts `late` seconds after its end; gives
/// the output's last line before the `logUri` and the count of reads.
async fn read_failed(late: Option<u64>) -> (String, usize) {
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
    let late = late.map(|at| ended + Duration::from_secs(at));
    let ran = loop {
        tokio::select! {
            biased;
            ran = &mut run => break ran.unwrap().unwrap(),
            () = clock.until_sleeping(1) => {
                let step = if Some(clock.now()) == late { 13 } else { 1 };
                clock.advance(Duration::from_secs(step));
            }
        }
    };
    assert_eq!(ran.exit, Exit::Code(1));
    let lines: Vec<&str> = ran.output.lines().collect();
    let [.., last, uri] = lines[..] else {
        panic!("{}", ran.output)
    };
    assert!(uri.contains("logs/viewer?execution="), "{uri}");
    (last.to_owned(), google.logging.requests().len())
}

/// The double itself: a run request with an `etag` no longer the job's, or one
/// that never was, starts the job as it stands now, as Cloud Run did
/// (`contract_stale_etag`), and leaves its trace on the job.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_double_ignores_the_etag_of_a_run_and_runs_the_job_as_it_stands() {
    let google = Arc::new(Google::default());
    google.accept("token");
    let base = google.clone().serve().await;
    let labels = [("sandcastle", "demo")];
    let call = async |method, path: &str, body: Value| -> Value {
        let request = reqwest::Client::new().request(method, format!("{base}/v2/{path}"));
        let request = request
            .bearer_auth("token")
            .header("Content-Type", "application/json");
        let answer = request.body(body.to_string()).send().await.unwrap();
        assert_eq!(answer.status(), 200, "{path}");
        serde_json::from_slice(&answer.bytes().await.unwrap()).unwrap()
    };
    (google.run).labelled_job(JOB, &labels, "deployer", Duration::ZERO, 1);
    let read = call(Method::GET, JOB, json!({})).await;
    (google.run).labelled_job(JOB, &labels, "deployer", Duration::ZERO, 2);
    for etag in [read["etag"].clone(), json!("\"never\"")] {
        let before = call(Method::GET, JOB, json!({})).await;
        assert_ne!(before["etag"], etag);
        let run = format!("{JOB}:run");
        let started = call(Method::POST, &run, json!({"etag": etag})).await;
        assert_eq!(started["metadata"]["taskCount"], 2, "{started}");
        let after = call(Method::GET, JOB, json!({})).await;
        let last = google.run.executions().pop().unwrap().name;
        assert_eq!(after["latestCreatedExecution"]["name"], last, "{after}");
        assert_ne!(after["etag"], before["etag"]);
        for kept in ["uid", "generation", "labels"] {
            assert_eq!(after[kept], before[kept], "{kept}");
        }
    }
    assert_eq!(google.run.executions().len(), 2);
}
