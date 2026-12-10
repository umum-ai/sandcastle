//! Migrations on `gcp` settings (`docs/gcp.md`): the stack declares hello's
//! migration as a Cloud Run job, given by its short name in `migrate`; a run
//! of it is an execution of that job, after the apply and before the probes,
//! its result the execution's (not its first task's), its output read from
//! Cloud Logging through the instance's log view. A failing migration reads
//! the same over REST, MCP and the CLI. A job without both labels, or
//! replaced after its labels were checked, is refused naming it, never run.

use std::{sync::Arc, time::Duration};

use axum::body::Body;
use http_body_util::BodyExt;
use sandcastle_core::{
    clock::Clock,
    faults::Faults,
    staging::{ResultBlock, Status},
};
use sandcastle_gcp::double::run::{End, Ran};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{
    common::router::call_as,
    gcp_installations::cli,
    gcp_world::{
        AGENT, CONFIG, Ended, Migrations, Serve, Stand, exchange,
        executions::MIGRATED,
        rest,
        walk::{create, events, get, ready},
    },
};

pub const NAME: &str = "first";
pub const SHORT: &str = "sc-first-hello-migrate";
pub const MIGRATE: &str = "projects/p/locations/europe-west1/jobs/sc-first-hello-migrate";

/// The stand, its stack declaring hello's migration job of `tasks` tasks,
/// and its `serve`.
pub async fn stand(tasks: usize) -> (Arc<Stand>, Serve) {
    let stand = Stand::new(CONFIG).await;
    *stand.tofu.migrate.lock().unwrap() = tasks;
    let serve = stand.serve(Faults::default());
    (stand, serve)
}

/// The executions of the job `job`.
pub fn runs_of(stand: &Stand, job: &str) -> Vec<Ran> {
    let all = stand.google.run.executions().into_iter();
    all.filter(|r| r.job == job).collect()
}

/// Moves the clock a second at a time while something sleeps on it within
/// 5 s, until an execution of converge ends: what it ended with.
pub async fn drive(stand: &Stand) -> Ended {
    loop {
        tokio::select! {
            biased;
            ended = stand.finished() => return ended,
            () = stand.clock.until_sleeping_within(Duration::from_secs(5)) => {
                stand.clock.advance(Duration::from_secs(1));
            }
        }
    }
}

/// The text of a link to full output, through the logs handler.
pub async fn opened(serve: &Serve, link: &str) -> String {
    let path = link.strip_prefix("https://serve.test").unwrap_or(link);
    let request = axum::http::Request::get(path).body(Body::empty()).unwrap();
    let answer = serve.router.clone().oneshot(request).await.unwrap();
    assert_eq!(answer.status(), 200, "{link}");
    let body = answer.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(body.to_vec()).unwrap()
}

/// A create of `NAME` that approves nothing (the stack approved by a ready
/// staging `warm` first), its migration held: the execution of the job.
async fn held(stand: &Arc<Stand>, serve: &Serve) -> Ran {
    hold(stand, serve).await;
    stand.migration().await
}

/// A create of `NAME` begun, the stack approved by a ready staging `warm`
/// first, the migrations held from now on.
pub async fn hold(stand: &Arc<Stand>, serve: &Serve) {
    ready(stand, serve, "warm", json!({})).await;
    stand.migration().await;
    *stand.migrations.lock().unwrap() = Migrations::Hold;
    let agent = exchange(&serve.router, AGENT).await;
    let body = json!({"name": NAME});
    let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &agent, body).await;
    assert_eq!(status, 200, "{handle}");
}

/// The error of `NAME`'s seq 1 over REST, MCP and the CLI.
async fn three_ways(stand: &Stand, serve: &Serve) -> [Value; 3] {
    let over_rest = get(serve, NAME).await;
    let agent = exchange(&serve.router, AGENT).await;
    let args = json!({"name": NAME});
    let over_mcp = call_as(serve.router.clone(), &agent, "get_staging", args).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(axum::serve(listener, serve.router.clone()).into_future());
    let dir = tempfile::tempdir().unwrap();
    let tokens = dir.path().to_str().unwrap();
    let login = ["login", "--github-token"];
    let [code, _, err] = cli(stand, &url, tokens, &format!("{AGENT}\n"), &login).await;
    assert_eq!(code, "0", "{err}");
    let [code, out, err] = cli(stand, &url, tokens, "", &["status", NAME]).await;
    assert_eq!(code, "0", "{err}");
    let from_the_cli: Value = serde_yaml::from_str(&out).unwrap();
    [over_rest, over_mcp.unwrap(), from_the_cli].map(|v| v["error"].clone())
}

/// The failed result of `NAME` read the same three ways, failed at
/// `migrate` with `message`, its excerpt holding `lines` and ending with the
/// execution's `logUri`, its link's output, through the logs handler,
/// holding them too.
async fn reads_failed(
    stand: &Stand,
    serve: &Serve,
    result: &ResultBlock,
    message: &str,
    lines: &[&str],
) {
    assert_eq!(result.status, Status::Failed, "{result:?}");
    assert!(!result.phases.contains_key("probe"), "{result:?}");
    let [over_rest, over_mcp, from_the_cli] = three_ways(stand, serve).await;
    assert_eq!(over_rest, over_mcp);
    assert_eq!(over_rest, from_the_cli);
    assert_eq!(over_rest["step"], "migrate");
    assert_eq!(over_rest["message"], message);
    let excerpt = over_rest["excerpt"].as_str().unwrap();
    for line in lines {
        assert!(excerpt.contains(line), "{line} in {excerpt}");
    }
    let last = excerpt.lines().last().unwrap();
    let uri = "https://console.cloud.google.com/logs/viewer?execution=";
    assert!(last.contains(uri), "{last}");
    let [link] = over_rest["links"].as_array().unwrap().as_slice() else {
        panic!("{over_rest}")
    };
    let link = link.as_str().unwrap();
    let path = format!("/logs/{NAME}/1/");
    assert!(
        link.starts_with(&format!("https://serve.test{path}")),
        "{link}"
    );
    let full = opened(serve, link).await;
    for line in lines {
        assert!(full.contains(line), "{line} in {full}");
    }
}

/// A create runs the job it applied once, an update of the same staging
/// the job its state recorded (the same `uid`: its own, not outside the
/// state) once again; each keeps the job's lines, read through the view.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn create_then_update_runs_the_recorded_job_on_both_seqs() {
    let (stand, serve) = stand(1).await;
    ready(&stand, &serve, NAME, json!({})).await;
    let uid = stand.google.run.jobs()[MIGRATE].clone();
    let update = create(&stand, &serve, NAME, json!({"hello": "feature"})).await;
    assert_eq!(
        (update.seq, update.status),
        (2, Status::Ready),
        "{update:?}"
    );
    assert_eq!(stand.google.run.jobs()[MIGRATE], uid);
    assert_eq!(runs_of(&stand, MIGRATE).len(), 2);
    for seq in [1, 2] {
        let events = events(&serve, NAME, seq).await;
        let ended = events
            .iter()
            .find(|e| e["event"] == "ended" && e["step"] == "migrate");
        let ended = ended.unwrap_or_else(|| panic!("{events:#?}"));
        assert_eq!(ended["job"], SHORT);
        let output = opened(&serve, ended["links"][0].as_str().unwrap()).await;
        for line in MIGRATED {
            assert!(output.contains(line), "{output}");
        }
    }
    let view = "projects/p/locations/global/buckets/_Default/views/sc-jobs";
    for request in stand.google.logging.requests() {
        assert_eq!(request["resourceNames"], json!([view]), "{request}");
    }
}

/// Two tasks: the first ends, the other runs on, and no probe starts; the
/// other fails with a code, its line arriving after the first's and behind
/// an empty page: the execution's result, its output both lines.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_two_task_execution_fails_with_its_failing_tasks_code() {
    let (stand, serve) = stand(2).await;
    stand.google.logging.search();
    let ran = held(&stand, &serve).await;
    let job = SHORT;
    let first = "hello migrate: task 0 applied 001_create_greetings";
    let failure = "ERROR: relation \"greetings\" already exists";
    stand
        .google
        .logging
        .line(job, &ran.name, first, stand.clock.now());
    stand.google.run.end_task(&ran.name, 0, End::Succeeded);
    for _ in 0..3 {
        stand
            .clock
            .until_sleeping_within(Duration::from_secs(1))
            .await;
        stand.clock.advance(Duration::from_secs(1));
    }
    let started = events(&serve, NAME, 1).await;
    assert!(
        !started.iter().any(|e| e["step"] == "probe"),
        "{started:#?}"
    );
    let later = stand.clock.now() + Duration::from_secs(3);
    stand.google.logging.line(job, &ran.name, failure, later);
    stand.google.run.end_task(&ran.name, 1, End::Exited(3));
    let result = drive(&stand).await.result.unwrap();
    let message = format!("migration job {SHORT} exited with code 3");
    reads_failed(&stand, &serve, &result, &message, &[first, failure]).await;
    assert_eq!(runs_of(&stand, MIGRATE).len(), 1);
}

/// One task failed with no exit code (a timeout): failed with no code,
/// never "ended by a signal".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failure_with_no_code_reads_so() {
    let (stand, serve) = stand(1).await;
    let ran = held(&stand, &serve).await;
    let line = "hello migrate: waiting for the database";
    stand
        .google
        .logging
        .line(SHORT, &ran.name, line, stand.clock.now());
    stand.google.run.end(&ran.name, End::Failed);
    let result = drive(&stand).await.result.unwrap();
    let message = format!("migration job {SHORT} failed with no exit code");
    reads_failed(&stand, &serve, &result, &message, &[line]).await;
}

/// The execution's tasks cancelled: the migration reads cancelled.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_execution_reads_cancelled() {
    let (stand, serve) = stand(1).await;
    let ran = held(&stand, &serve).await;
    let line = "hello migrate: applying 001_create_greetings";
    stand
        .google
        .logging
        .line(SHORT, &ran.name, line, stand.clock.now());
    stand.google.run.end(&ran.name, End::Cancelled);
    let result = drive(&stand).await.result.unwrap();
    let message = format!("migration job {SHORT} was cancelled");
    reads_failed(&stand, &serve, &result, &message, &[line]).await;
}

/// Two tasks: one fails with a code while the other runs, then the
/// execution is cancelled: it reads cancelled, not the failed task's code.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_execution_cancelled_after_a_task_failed_reads_cancelled() {
    let (stand, serve) = stand(2).await;
    let ran = held(&stand, &serve).await;
    let line = "hello migrate: task 0 failed";
    stand
        .google
        .logging
        .line(SHORT, &ran.name, line, stand.clock.now());
    stand.google.run.end_task(&ran.name, 0, End::Exited(3));
    stand.google.run.cancel(&ran.name);
    let result = drive(&stand).await.result.unwrap();
    let message = format!("migration job {SHORT} was cancelled");
    reads_failed(&stand, &serve, &result, &message, &[line]).await;
}

/// The job relabelled after the apply: with another instance, then with
/// another staging; then replaced between the check of its labels and its
/// run. Each update is refused naming the job, and runs no execution of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mislabelled_or_replaced_job_is_refused_and_never_run() {
    let (stand, serve) = stand(1).await;
    ready(&stand, &serve, NAME, json!({})).await;
    let wrong: [&[(&str, &str)]; 2] = [
        &[("sandcastle", NAME), ("sandcastle-instance", "other")],
        &[("sandcastle", "other"), ("sandcastle-instance", "sc")],
    ];
    for (seq, labels) in (2..).zip(wrong) {
        // relabelled in place: the state still holds its uid
        stand.google.run.relabel(MIGRATE, labels);
        let result = create(&stand, &serve, NAME, json!({})).await;
        let error = result.error.clone().unwrap();
        assert_eq!(
            (result.seq, error.step.as_str()),
            (seq, "migrate"),
            "{result:?}"
        );
        assert!(error.message.contains(MIGRATE), "{}", error.message);
        assert!(error.message.contains("not labelled"), "{}", error.message);
        assert_eq!(runs_of(&stand, MIGRATE).len(), 1, "{result:?}");
    }
    let labels = [("sandcastle", NAME), ("sandcastle-instance", "sc")];
    stand.google.run.relabel(MIGRATE, &labels);
    stand.google.run.replace_after_get(MIGRATE);
    let result = create(&stand, &serve, NAME, json!({})).await;
    let error = result.error.clone().unwrap();
    assert_eq!(error.step, "migrate", "{result:?}");
    assert!(error.message.contains(MIGRATE), "{}", error.message);
    assert!(error.message.contains("changed since"), "{}", error.message);
    assert_eq!(runs_of(&stand, MIGRATE).len(), 1);
}
