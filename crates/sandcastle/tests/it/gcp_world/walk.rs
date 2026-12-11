//! A staging walked over REST on the stand: a create (an update, given the
//! name of a staging that exists) to where its execution ends, an approval,
//! both to `ready`, a destroy; a pass of `sandcastle reconcile`; the bot's
//! comments.

use std::time::Duration;

use axum::body::Body;
use http_body_util::BodyExt;
use sandcastle_core::staging::{ResultBlock, Status};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{AGENT, APPROVER, Serve, Stand, exchange, rest};

/// What `run` gives, the clock moved on after each fault the double's
/// requests meet, until the next request: over the pause of a read that is
/// asked again, and never past a limit of something else.
pub async fn repeating<T>(stand: &Stand, run: impl Future<Output = T>) -> T {
    let (faults, clock) = (&stand.google.faults, &stand.clock);
    let pauses = async {
        loop {
            faults.met().await;
            let asked = faults.asked().len();
            // the pause, beside the renewal of the lease
            while tokio::select! {
                biased;
                () = faults.more(asked) => false,
                () = clock.until_sleeping(2) => true,
            } {
                clock.advance(Duration::from_secs(1));
            }
        }
    };
    tokio::select! {
        biased;
        done = run => done,
        () = pauses => unreachable!("it has no end"),
    }
}

/// The create of `name` with `overrides`: the result its execution ended
/// with.
pub async fn create(stand: &Stand, serve: &Serve, name: &str, overrides: Value) -> ResultBlock {
    let agent = exchange(&serve.router, AGENT).await;
    let body = json!({"name": name, "overrides": overrides});
    let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &agent, body).await;
    assert_eq!(status, 200, "{handle}");
    stand.finished().await.result.unwrap()
}

/// The approval `id`: its answer, and the result the restarted seq's
/// execution ended with.
pub async fn approve(stand: &Stand, serve: &Serve, id: &str) -> (Value, ResultBlock) {
    let approver = exchange(&serve.router, APPROVER).await;
    let path = format!("/v1/approvals/{id}");
    let (status, body) = rest(&serve.router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    (body, stand.finished().await.result.unwrap())
}

/// The create of `name` with `overrides`, approved when it waits for it:
/// its result, `ready`.
pub async fn ready(stand: &Stand, serve: &Serve, name: &str, overrides: Value) -> ResultBlock {
    let mut result = create(stand, serve, name, overrides).await;
    if result.status == Status::AwaitingApproval {
        let id = result.approval.clone().unwrap().id;
        result = approve(stand, serve, &id).await.1;
    }
    assert_eq!(result.status, Status::Ready, "{result:?}");
    result
}

/// `GET /v1/stagings/{name}`: the result block of its latest seq.
pub async fn get(serve: &Serve, name: &str) -> Value {
    let agent = exchange(&serve.router, AGENT).await;
    let path = format!("/v1/stagings/{name}");
    let (status, body) = rest(&serve.router, "GET", &path, &agent, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    body
}

/// The destroy of `name`: the result its execution ended with,
/// `destroyed`.
pub async fn destroyed(stand: &Stand, serve: &Serve, name: &str) -> ResultBlock {
    let agent = exchange(&serve.router, AGENT).await;
    let path = format!("/v1/stagings/{name}");
    let (status, handle) = rest(&serve.router, "DELETE", &path, &agent, Value::Null).await;
    assert_eq!(status, 200, "{handle}");
    let result = stand.finished().await.result.unwrap();
    assert_eq!(result.status, Status::Destroyed, "{result:?}");
    result
}

/// The events of `name`'s seq `seq`, as `GET /v1/stagings/{name}/logs`
/// answers them.
pub async fn events(serve: &Serve, name: &str, seq: u64) -> Vec<Value> {
    let agent = exchange(&serve.router, AGENT).await;
    let path = format!("/v1/stagings/{name}/logs?seq={seq}");
    let (status, body) = rest(&serve.router, "GET", &path, &agent, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    body["events"].as_array().unwrap().clone()
}

/// Whether a pass's `lines` say it found the execution `dead` of `name`'s
/// seq `seq` dead and launched start `start`.
pub fn restarted(lines: &[String], name: &str, seq: u64, dead: &str, start: u32) -> bool {
    let line = format!(
        "{name} seq {seq}: holder {dead} of start {} is dead; launched start {start}",
        start - 1
    );
    lines.contains(&line)
}

/// The execution of the converge job created last.
pub fn last_execution(stand: &Stand) -> String {
    let runs = stand.google.run.executions().into_iter();
    let runs: Vec<_> = runs.filter(|r| r.job == super::JOB).collect();
    runs.last().unwrap().name.clone()
}

/// One pass of `sandcastle reconcile`, a process of its own begun now:
/// what it prints, its first line naming it.
pub async fn pass(stand: &Stand) -> Vec<String> {
    let ops = stand.start().reconciler().unwrap();
    let mut lines = vec![sandcastle::serve::header(&ops)];
    lines.extend(sandcastle_server::reconcile(&ops).await);
    lines
}

/// The comments on `repo`'s issue or pull request `number`, on the fake.
pub async fn comments(stand: &Stand, repo: &str, number: u64) -> Vec<Value> {
    let path = format!("/repos/{repo}/issues/{number}/comments?per_page=100");
    let request = axum::http::Request::get(path).body(Body::empty()).unwrap();
    let answer = stand.fake.clone().oneshot(request).await.unwrap();
    let body = answer.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&body).unwrap()
}
