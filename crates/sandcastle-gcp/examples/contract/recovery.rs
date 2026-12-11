//! What the recovery and the migrations assume of Cloud Run where a run goes
//! wrong: how an execution cancelled while it runs reads, what a `jobs.run`
//! and a service's delete do with an `etag` no longer current, and what moves
//! a job's `uid` and `generation`.

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use reqwest::{Method, StatusCode};
use sandcastle_core::{clock::SystemClock, providers::Executor, store::MemStore};
use sandcastle_gcp::executor::CloudRun;
use serde_json::{Value, json};

use super::{
    Checked, Verdict,
    cleanup::{Scope, gone},
    run::IMAGE,
};

/// Makes the suite's job `<prefix>-<kind>`, whose container runs `script`:
/// its resource name.
pub async fn job(scope: &Scope<'_>, kind: &str, script: &str) -> anyhow::Result<String> {
    let parent = format!("projects/{}/locations/{}", scope.project, scope.region);
    let id = format!("{}-{kind}", scope.prefix);
    let body = json!({
        "labels": {"sandcastle-contract": "true"},
        "template": {"taskCount": 1, "template": {
            "maxRetries": 0,
            "timeout": "600s",
            "containers": [{"image": IMAGE, "command": ["sh", "-c", script]}],
        }},
    });
    let url = format!("{}/v2/{parent}/jobs?jobId={id}", scope.bases.run);
    let made = scope.api.ok(Method::POST, &url, Some(&body)).await?;
    scope.api.done(&scope.bases.run, "v2", made).await?;
    Ok(format!("{parent}/jobs/{id}"))
}

/// Runs `job`: the resource name of the execution it made.
pub async fn start(scope: &Scope<'_>, job: &str) -> anyhow::Result<String> {
    let url = format!("{}/v2/{job}:run", scope.bases.run);
    let operation = scope.api.ok(Method::POST, &url, Some(&json!({}))).await?;
    let name = operation["metadata"]["name"].as_str();
    Ok(name.context("jobs.run named no execution")?.to_owned())
}

/// Reads `url` every three seconds until `met` holds of it, for five minutes
/// at most; `what` names it in the error.
async fn until(
    scope: &Scope<'_>,
    url: &str,
    what: &str,
    met: impl Fn(&Value) -> bool + Send,
) -> anyhow::Result<Value> {
    let mut read = Value::Null;
    for _ in 0..100 {
        read = scope.api.ok(Method::GET, url, None).await?;
        if met(&read) {
            return Ok(read);
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    anyhow::bail!("{url}: {what} not seen in five minutes; the last read: {read}")
}

/// An execution cancelled while its container runs.
pub async fn cancelled(scope: &Scope<'_>) -> Checked {
    vec![("contract_execution_cancelled", cancel(scope).await)]
}

async fn cancel(scope: &Scope<'_>) -> anyhow::Result<Verdict> {
    let job = job(scope, "cancel", "sleep 500").await?;
    let execution = start(scope, &job).await?;
    let url = format!("{}/v2/{execution}", scope.bases.run);
    until(scope, &url, "a running task", |e| {
        e["runningCount"].as_u64() == Some(1)
    })
    .await?;
    let cancelling = scope
        .api
        .ok(Method::POST, &format!("{url}:cancel"), Some(&json!({})))
        .await?;
    scope.api.done(&scope.bases.run, "v2", cancelling).await?;
    let read = until(scope, &url, "its end", |e| e["completionTime"].is_string()).await?;

    // the recovery's own read of it, as the executor of an instance
    let id = execution.rsplit('/').next().unwrap_or_default();
    let adapter = CloudRun {
        base: scope.bases.run.clone(),
        job: job.clone(),
        roots_job: String::new(),
        reconcile_job: String::new(),
        settings: "/nowhere".into(),
        credentials: scope.api.credentials.clone(),
        store: Arc::new(MemStore::default()),
        clock: Arc::new(SystemClock),
        tokens: None,
    };
    let alive = adapter.alive(id).await?;
    let completed = (read["conditions"].as_array().into_iter().flatten())
        .find(|c| c["type"] == "Completed")
        .cloned()
        .unwrap_or_default();
    Ok(Verdict::of(
        &[
            ("the recovery reads it ended", !alive),
            (
                "its cancelledCount is 1",
                read["cancelledCount"].as_u64() == Some(1),
            ),
            (
                "its Completed condition's reason is CANCELLED",
                completed["executionReason"] == "CANCELLED",
            ),
        ],
        format!(
            "the recovery reads it alive: {alive}; runningCount {}, succeededCount {}, failedCount {}, cancelledCount {}, completionTime {}; its Completed condition {completed}",
            read["runningCount"],
            read["succeededCount"],
            read["failedCount"],
            read["cancelledCount"],
            read["completionTime"],
        ),
    ))
}

/// A `jobs.run` and a service's delete with an `etag` read before a change:
/// the run ignores it, which is why the adapter sends none and compares the
/// job around its start (`jobs.rs`); the delete is refused, which keeps a
/// service changed since it was read (`remnants.rs`). What that comparison
/// reads of the job: its own run moves neither the `uid` nor the `generation`,
/// a change of its template moves the `generation`, and a job made anew under
/// its name has another `uid`.
pub async fn stale_etag(scope: &Scope<'_>) -> Checked {
    vec![("contract_stale_etag", stale(scope).await)]
}

async fn stale(scope: &Scope<'_>) -> anyhow::Result<Verdict> {
    let job = job(scope, "etag", "true").await?;
    let old = changed(scope, &job, label("changed")).await?;
    let before = Identity::read(scope, &job).await?;
    let run = format!("{}/v2/{job}:run", scope.bases.run);
    let ran = answer(scope, Method::POST, &run, Some(&json!({"etag": old}))).await?;
    let url = format!("{}/v2/{job}/executions", scope.bases.run);
    let executions = scope.api.list(&url, "executions").await?;
    for execution in &executions {
        let name = execution["name"].as_str().context("no name")?;
        let url = format!("{}/v2/{name}", scope.bases.run);
        until(scope, &url, "its end", |e| e["completionTime"].is_string()).await?;
    }
    let run_once = Identity::read(scope, &job).await?;
    changed(scope, &job, label("again")).await?;
    let labelled = Identity::read(scope, &job).await?;
    changed(scope, &job, label("changed")).await?;
    let back = Identity::read(scope, &job).await?;
    changed(scope, &job, |read| {
        read["template"]["template"]["timeout"] = json!("300s");
    })
    .await?;
    let updated = Identity::read(scope, &job).await?;
    gone(scope, &scope.bases.run, "v2", &job).await?;
    self::job(scope, "etag", "true").await?;
    let anew = Identity::read(scope, &job).await?;

    let parent = format!("projects/{}/locations/{}", scope.project, scope.region);
    let id = format!("{}-service", scope.prefix);
    let body = json!({
        "labels": {"sandcastle-contract": "true"},
        "ingress": "INGRESS_TRAFFIC_INTERNAL_ONLY",
        "template": {"containers": [{
            "image": IMAGE,
            "command": ["sh", "-c", "exec httpd -f -p 8080"],
        }]},
    });
    let url = format!("{}/v2/{parent}/services?serviceId={id}", scope.bases.run);
    let made = scope.api.ok(Method::POST, &url, Some(&body)).await?;
    scope.api.done(&scope.bases.run, "v2", made).await?;
    let service = format!("{parent}/services/{id}");
    let old = changed(scope, &service, label("changed")).await?;
    let url = format!("{}/v2/{service}", scope.bases.run);
    let delete = format!("{url}?etag={}", super::api::escape(&old));
    let deleted = answer(scope, Method::DELETE, &delete, None).await?;
    let (kept, _) = scope.api.send(Method::GET, &url, None).await?;

    Ok(Verdict::of(
        &[
            (
                "jobs.run takes a stale etag",
                ran == "200 and the operation succeeded",
            ),
            ("it makes one execution", executions.len() == 1),
            (
                "a service's delete with a stale etag is refused 409",
                deleted.starts_with("409"),
            ),
            ("the service is kept", kept == StatusCode::OK),
            (
                "a job's run keeps its uid and generation",
                run_once == before,
            ),
            (
                "an update of its template moves its generation",
                updated.generation != back.generation,
            ),
            ("a job made anew has another uid", anew.uid != updated.uid),
        ],
        format!(
            "jobs.run: {ran}; executions made: {}\nthe service's delete: {deleted}; its get then: {kept}\n\
             the job before its run: {before:?}, after it: {run_once:?}\n\
             its template updated: {updated:?}; deleted and made anew: {anew:?}\n\
             outside the verdict: a label changed: {labelled:?}, then put back: {back:?}",
            executions.len()
        ),
    ))
}

/// What the migrations compare of a job around its start, beside its labels.
#[derive(Debug, PartialEq, Eq)]
struct Identity {
    uid: String,
    generation: String,
}

impl Identity {
    async fn read(scope: &Scope<'_>, job: &str) -> anyhow::Result<Self> {
        let url = format!("{}/v2/{job}", scope.bases.run);
        let read = scope.api.ok(Method::GET, &url, None).await?;
        let text = |field: &str| read[field].as_str().map(String::from);
        Ok(Self {
            uid: text("uid").context("no uid")?,
            generation: text("generation").context("no generation")?,
        })
    }
}

/// A change of the suite's label to `value`.
fn label(value: &str) -> impl FnOnce(&mut Value) + Send {
    let value = json!(value);
    |read| read["labels"]["sandcastle-contract"] = value
}

/// Makes `change` in the job or service `name`: the `etag` it had before.
async fn changed(
    scope: &Scope<'_>,
    name: &str,
    change: impl FnOnce(&mut Value) + Send,
) -> anyhow::Result<String> {
    let url = format!("{}/v2/{name}", scope.bases.run);
    let mut read = scope.api.ok(Method::GET, &url, None).await?;
    let old = read["etag"].as_str().context("no etag")?.to_owned();
    change(&mut read);
    // an update with no etag is not refused for what a run's end moved meanwhile
    read.as_object_mut().context("no object")?.remove("etag");
    let changing = scope.api.ok(Method::PATCH, &url, Some(&read)).await?;
    scope.api.done(&scope.bases.run, "v2", changing).await?;
    let now = scope.api.ok(Method::GET, &url, None).await?;
    anyhow::ensure!(
        now["etag"] != old.as_str(),
        "the change kept the etag {old}"
    );
    Ok(old)
}

/// What Google answered a call: its status and body when it was refused, or,
/// when it was accepted, its status and how its operation ended.
async fn answer(
    scope: &Scope<'_>,
    method: Method,
    url: &str,
    body: Option<&Value>,
) -> anyhow::Result<String> {
    let (status, said) = scope.api.send(method, url, body).await?;
    if !status.is_success() {
        return Ok(format!("{} {said}", status.as_u16()));
    }
    let end = scope.api.done(&scope.bases.run, "v2", said).await;
    Ok(match end {
        Ok(_) => format!("{} and the operation succeeded", status.as_u16()),
        Err(e) => format!("{} and then {e:#}", status.as_u16()),
    })
}
