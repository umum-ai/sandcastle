//! Migrations on `gcp` settings (`docs/gcp-migrations.md`): the stack declares hello's
//! migration as a Cloud Run job, given by its short name in `migrate`; a run
//! of it is an execution of that job, after the apply and before the probes,
//! its result the execution's (not its first task's), its output read from
//! Cloud Logging through the instance's log view. A failing migration reads
//! the same over REST, MCP and the CLI. A job without both labels when it is
//! checked, or changed while an earlier execution of it is awaited, is refused
//! naming it, never run; one found changed, or not to be read, right after its
//! start fails the migration once its execution ended, its output not asked
//! for.

use std::{sync::Arc, time::Duration};

use axum::{body::Body, http::StatusCode};
use http_body_util::BodyExt;
use sandcastle_core::{
    clock::Clock,
    faults::Faults,
    staging::{ResultBlock, Status},
};
use sandcastle_gcp::double::run::{End, Ran, Runs};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{
    common::router::call_as,
    gcp_installations::cli,
    gcp_world::{
        AGENT, CONFIG, Ended, Migrations, Serve, Stand, TOKEN, exchange,
        executions::MIGRATED,
        rest,
        walk::{create, events, get, ready},
    },
};

pub const NAME: &str = "first";
pub const SHORT: &str = "sc-first-hello-migrate";
pub const MIGRATE: &str = "projects/p/locations/europe-west1/jobs/sc-first-hello-migrate";

/// The labels of `NAME`'s migration job, and of another staging's.
const OWN: [(&str, &str); 2] = [("sandcastle", NAME), ("sandcastle-instance", "sc")];
const ANOTHERS: [(&str, &str); 2] = [("sandcastle", "other"), ("sandcastle-instance", "sc")];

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
    hold(stand, serve, Migrations::Hold).await;
    stand.migration().await
}

/// A create of `NAME` begun, the stack approved by a ready staging `warm`
/// first, the migrations held, or `doing` otherwise, from now on.
pub async fn hold(stand: &Arc<Stand>, serve: &Serve, doing: Migrations) {
    ready(stand, serve, "warm", json!({})).await;
    stand.migration().await;
    *stand.migrations.lock().unwrap() = doing;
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
    let runs = runs_of(&stand, MIGRATE);
    assert_eq!(runs.len(), 2);
    // each run left its trace on the job, which is no change of it
    let (_, job) = called(&stand, reqwest::Method::GET, MIGRATE).await;
    assert_eq!(job["executionCount"], 2, "{job}");
    assert_eq!(job["latestCreatedExecution"]["name"], runs[1].name, "{job}");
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
/// another staging. Each update is refused naming the job, and runs no
/// execution of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mislabelled_or_replaced_job_is_refused_and_never_run() {
    let (stand, serve) = stand(1).await;
    ready(&stand, &serve, NAME, json!({})).await;
    let instance = [("sandcastle", NAME), ("sandcastle-instance", "other")];
    for (seq, labels) in (2..).zip([instance, ANOTHERS]) {
        // relabelled in place: the state still holds its uid
        stand.google.run.relabel(MIGRATE, &labels);
        let result = create(&stand, &serve, NAME, json!({})).await;
        assert_eq!(result.seq, seq, "{result:?}");
        refused(&result, "not labelled");
        assert_eq!(runs_of(&stand, MIGRATE).len(), 1, "{result:?}");
    }
}

/// `method` of the Cloud Run resource `path`: its status and body.
async fn called(stand: &Stand, method: reqwest::Method, path: &str) -> (u16, Value) {
    let url = format!("{}/v2/{path}", stand.base);
    let request = reqwest::Client::new().request(method, url);
    let request = request.bearer_auth(TOKEN).json(&json!({}));
    let answer = request.send().await.unwrap();
    (answer.status().as_u16(), answer.json().await.unwrap())
}

/// `result` failed at `migrate`, its message Sandcastle's own: it names the
/// job and says `why`, and stands alone where an output would.
fn refused(result: &ResultBlock, why: &str) {
    assert_eq!(result.status, Status::Failed, "{result:?}");
    let error = result.error.clone().unwrap();
    assert_eq!(error.step, "migrate", "{result:?}");
    assert!(error.message.contains(MIGRATE), "{}", error.message);
    assert!(error.message.contains(why), "{}", error.message);
    assert_eq!(error.excerpt, error.message);
}

/// Nobody asked Cloud Logging for the execution `ran`.
fn unasked(stand: &Stand, ran: &Ran) {
    let asked = stand.google.logging.requests();
    let of_it = |r: &&Value| r["filter"].as_str().unwrap().contains(&ran.name);
    assert_eq!(asked.iter().find(of_it), None);
}

/// For 3 s `NAME`'s seq `seq` runs on and `only` is the one execution of its
/// job, still running.
async fn waits(stand: &Stand, serve: &Serve, seq: u64, only: &Ran) {
    for _ in 0..3 {
        let clock = &stand.clock;
        clock.until_sleeping_within(Duration::from_secs(1)).await;
        let now = get(serve, NAME).await;
        assert_eq!(
            (&now["seq"], &now["status"]),
            (&json!(seq), &json!("converging"))
        );
        assert_eq!(runs_of(stand, MIGRATE), std::slice::from_ref(only));
        assert!(stand.google.run.running(&only.name));
        clock.advance(Duration::from_secs(1));
    }
}

/// A change of `NAME`'s migration job by another writer.
type Change = fn(&Runs);

const RELABELLED: Change = |runs| runs.relabel(MIGRATE, &ANOTHERS);
const CHANGED: Change = |runs| runs.change(MIGRATE);

/// Another execution of the job is held open as an update checks the job and
/// awaits it. Meanwhile the job is relabelled, its template changed, or the
/// job replaced by one of the same labels, in place or deleted first, with its
/// executions: refused naming it once the earlier execution is over, no other
/// made.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_changed_while_an_earlier_execution_is_awaited_is_refused() {
    let replaced: Change = |runs| {
        runs.labelled_job(MIGRATE, &OWN, "deployer", Duration::ZERO, 1);
    };
    let made_anew: Change = |runs| {
        runs.drop_job(MIGRATE);
        runs.labelled_job(MIGRATE, &OWN, "deployer", Duration::ZERO, 1);
    };
    for change in [RELABELLED, CHANGED, replaced, made_anew] {
        let (stand, serve) = stand(1).await;
        ready(&stand, &serve, NAME, json!({})).await;
        stand.migration().await;
        *stand.migrations.lock().unwrap() = Migrations::Hold;
        let path = format!("{MIGRATE}:run");
        let (status, body) = called(&stand, reqwest::Method::POST, &path).await;
        assert_eq!(status, 200, "{body}");
        let earlier = stand.migration().await;
        let agent = exchange(&serve.router, AGENT).await;
        let update = json!({"name": NAME});
        let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &agent, update).await;
        assert_eq!(status, 200, "{handle}");
        let clock = &stand.clock;
        clock.until_sleeping_within(Duration::from_secs(1)).await;

        change(&stand.google.run);
        let gone = runs_of(&stand, MIGRATE).is_empty();
        if !gone {
            clock.advance(Duration::from_secs(1));
            clock.until_sleeping_within(Duration::from_secs(1)).await;
            assert_eq!(get(&serve, NAME).await["status"], "converging");
            stand.google.run.end(&earlier.name, End::Succeeded);
        }
        let result = drive(&stand).await.result.unwrap();
        refused(&result, "changed since");
        let runs = runs_of(&stand, MIGRATE);
        assert_eq!(runs.len(), if gone { 0 } else { 2 }, "{runs:?}");
    }
}

/// Between the last check of the job and its start its template is changed, its
/// labels are, or another staging's job takes its place: its one execution is
/// awaited to its end, the seq running, and the migration fails, nothing of
/// the execution's output asked for.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_found_changed_after_its_start_fails_the_migration_and_shows_no_output() {
    let replaced: Change = |runs| {
        runs.labelled_job(MIGRATE, &ANOTHERS, "deployer", Duration::ZERO, 1);
    };
    for change in [CHANGED, RELABELLED, replaced] {
        let (stand, serve) = stand(1).await;
        stand.google.run.before_run(MIGRATE, change);
        let ran = held(&stand, &serve).await;
        waits(&stand, &serve, 1, &ran).await;
        stand.google.run.end(&ran.name, End::Succeeded);
        let result = drive(&stand).await.result.unwrap();
        refused(&result, "changed between");
        unasked(&stand, &ran);
        assert_eq!(runs_of(&stand, MIGRATE), [ran]);
    }
}

/// The one read of the job after its start fails: the execution is awaited all
/// the same, and only then the migration fails, as not confirmed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_migration_whose_job_cannot_be_read_again_fails_once_its_execution_ended() {
    let (stand, serve) = stand(1).await;
    let unread: Change = |runs| runs.fail_runs(StatusCode::SERVICE_UNAVAILABLE);
    stand.google.run.before_run(MIGRATE, unread);
    let ran = held(&stand, &serve).await;
    waits(&stand, &serve, 1, &ran).await;
    stand.google.run.end(&ran.name, End::Succeeded);
    let result = drive(&stand).await.result.unwrap();
    refused(&result, "could not be confirmed");
    unasked(&stand, &ran);
    assert_eq!(runs_of(&stand, MIGRATE), [ran]);
}

/// The job deleted with its execution right after the start: nothing is left
/// to await, and the migration fails with the clock standing still. An
/// execution deleted alone, while it is awaited, fails it at the next read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_migration_whose_execution_is_gone_fails_at_once() {
    let (stand, serve) = stand(1).await;
    hold(&stand, &serve, Migrations::Vanish).await;
    let before = stand.clock.now();
    let result = stand.finished().await.result.unwrap();
    assert_eq!(stand.clock.now(), before);
    refused(&result, "is gone, Cloud Run no longer knows it");
    unasked(&stand, &stand.migration().await);

    let (stand, serve) = self::stand(1).await;
    let ran = held(&stand, &serve).await;
    waits(&stand, &serve, 1, &ran).await;
    stand.google.run.delete(&ran.name);
    let result = drive(&stand).await.result.unwrap();
    refused(&result, "is gone, Cloud Run no longer knows it");
    unasked(&stand, &ran);
}

/// A read of the awaited execution that fails says nothing of its end: it is
/// asked again, and the migration counts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_read_of_the_awaited_execution_is_asked_again() {
    let (stand, serve) = stand(1).await;
    let ran = held(&stand, &serve).await;
    stand
        .clock
        .until_sleeping_within(Duration::from_secs(1))
        .await;
    stand.google.run.fail_runs(StatusCode::SERVICE_UNAVAILABLE);
    stand.clock.advance(Duration::from_secs(1));
    waits(&stand, &serve, 1, &ran).await;
    stand.google.run.end(&ran.name, End::Succeeded);
    let result = drive(&stand).await.result.unwrap();
    assert_eq!(result.status, Status::Ready, "{result:?}");
}
