//! Cloud Run's three points: the `Execution` in the metadata of `jobs.run`'s
//! operation, the overridden `args` in `Execution.template` (found by the
//! adapter's own lookup of a launch), and `CLOUD_RUN_EXECUTION` being the
//! execution's short name.

use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::Context;
use reqwest::Method;
use sandcastle_core::{
    clock::SystemClock,
    providers::{Executor, Launch},
    staging::rfc3339,
    store::{MemStore, Store},
};
use sandcastle_gcp::executor::CloudRun;
use serde_json::{Value, json};

use super::{Checked, Verdict, cleanup::Scope};

/// Cloud Logging's API, where the job's line is read.
const LOGGING: &str = "https://logging.googleapis.com";

/// The image of the suite's jobs: a shell that prints what it reads.
pub const IMAGE: &str = "mirror.gcr.io/library/busybox:latest";

/// Makes the suite's job; runs it with overridden `args` as the adapter
/// does; the three verdicts.
pub async fn check(scope: &Scope<'_>) -> anyhow::Result<Checked> {
    let Scope {
        api,
        bases,
        project,
        region,
        prefix,
    } = scope;
    let parent = format!("projects/{project}/locations/{region}");
    let id = format!("{prefix}-job");
    let job = json!({
        "labels": {"sandcastle-contract": "true"},
        "template": {"taskCount": 1, "template": {
            "maxRetries": 0,
            "timeout": "120s",
            "containers": [{
                "image": IMAGE,
                "command": ["sh", "-c", "echo CLOUD_RUN_EXECUTION=$CLOUD_RUN_EXECUTION args=$*", "sh"],
                "args": ["the-job's-own"],
            }],
        }},
    });
    let url = format!("{}/v2/{parent}/jobs?jobId={id}", bases.run);
    let made = api.ok(Method::POST, &url, Some(&job)).await?;
    api.done(&bases.run, "v2", made).await?;
    let job = format!("{parent}/jobs/{id}");

    // 1: the raw answer of `jobs.run`, its overrides the adapter's shape
    let key = "contract-launch-1";
    let args = ["converge", "--settings", "/nowhere", "--launch", key];
    let body = json!({"overrides": {"containerOverrides": [{"args": args}]}});
    let operation = api
        .ok(
            Method::POST,
            &format!("{}/v2/{job}:run", bases.run),
            Some(&body),
        )
        .await?;
    let metadata = &operation["metadata"];
    let name = metadata["name"].as_str().unwrap_or_default();
    let execution = name.rsplit('/').next().unwrap_or_default().to_owned();
    let first = Verdict {
        holds: metadata["@type"] == "type.googleapis.com/google.cloud.run.v2.Execution"
            && name.starts_with(&format!("{job}/executions/")),
        seen: format!("metadata @type {}, name {name:?}", metadata["@type"]),
    };

    // 2: the adapter's lookup of a launch whose record holds only its mark
    let store = Arc::new(MemStore::default());
    store.put(&format!("launches/{key}"), b"{}", 0)?;
    let adapter = CloudRun {
        base: bases.run.clone(),
        job: job.clone(),
        roots_job: String::new(),
        reconcile_job: String::new(),
        settings: "/nowhere".into(),
        credentials: api.credentials.clone(),
        store,
        clock: Arc::new(SystemClock),
        tokens: None,
    };
    let found = adapter.launched(key).await?;
    let url = format!("{}/v2/{job}/executions/{execution}", bases.run);
    let read = api.ok(Method::GET, &url, None).await?;
    let template = &read["template"]["containers"][0]["args"];
    let second = Verdict {
        holds: found == Launch::Execution(execution.clone()) && *template == json!(args),
        seen: format!("the lookup found {found:?}; Execution.template's args {template}"),
    };

    // 3: what the container read, from its log line
    let third = async {
        let ended = ended(scope, &url).await?;
        let line = logged(scope, &id, &execution).await?;
        let expected = format!("CLOUD_RUN_EXECUTION={execution} args={}", args.join(" "));
        anyhow::Ok(Verdict {
            holds: line == expected,
            seen: format!("execution {execution} ended {ended}; its log line {line:?}"),
        })
    };
    Ok(vec![
        ("run-operation-execution", Ok(first)),
        ("execution-template-args", Ok(second)),
        ("cloud-run-execution-short-name", third.await),
    ])
}

/// The execution at `url` once it completed (five minutes at most): how.
async fn ended(scope: &Scope<'_>, url: &str) -> anyhow::Result<String> {
    for _ in 0..60 {
        let read = scope.api.ok(Method::GET, url, None).await?;
        if read["completionTime"].is_string() {
            let count = |field: &str| read[field].as_u64().unwrap_or(0);
            return Ok(format!(
                "succeeded {} failed {} cancelled {}",
                count("succeededCount"),
                count("failedCount"),
                count("cancelledCount")
            ));
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    anyhow::bail!("{url} did not complete in five minutes")
}

/// The text the execution `execution` of the job `job` logged, read from
/// Cloud Logging (three minutes at most for it to arrive). A list may
/// answer a page with no entries and a `nextPageToken` while it searches:
/// every page is read.
async fn logged(scope: &Scope<'_>, job: &str, execution: &str) -> anyhow::Result<String> {
    let filter = format!(
        "resource.type=\"cloud_run_job\" AND resource.labels.job_name=\"{job}\" AND labels.\"run.googleapis.com/execution_name\"=\"{execution}\" AND textPayload:\"CLOUD_RUN_EXECUTION=\" AND timestamp>=\"{}\"",
        rfc3339((SystemTime::now() - Duration::from_hours(1)).duration_since(UNIX_EPOCH)?)
    );
    let url = format!("{LOGGING}/v2/entries:list");
    for _ in 0..36 {
        let mut body = json!({
            "resourceNames": [format!("projects/{}", scope.project)],
            "filter": filter,
            "pageSize": 10,
        });
        loop {
            let answer: Value = scope.api.ok(Method::POST, &url, Some(&body)).await?;
            let entries = answer["entries"].as_array().cloned().unwrap_or_default();
            if let Some(entry) = entries.first() {
                let text = entry["textPayload"]
                    .as_str()
                    .context("an entry with no text")?;
                return Ok(text.trim().to_owned());
            }
            match answer["nextPageToken"].as_str() {
                Some(token) if !token.is_empty() => body["pageToken"] = json!(token),
                _ => break,
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    anyhow::bail!("no log line of {execution} in Cloud Logging after three minutes")
}
