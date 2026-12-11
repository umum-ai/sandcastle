//! The suite's jobs, and a change of what it made on Cloud Run.

use anyhow::Context;
use reqwest::Method;
use serde_json::{Value, json};

use super::cleanup::Scope;

/// The image of the suite's jobs: a shell that prints what it reads.
pub const IMAGE: &str = "mirror.gcr.io/library/busybox:latest";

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

/// A change of the suite's label to `value`.
pub fn label(value: &str) -> impl FnOnce(&mut Value) + Send {
    let value = json!(value);
    |read| read["labels"]["sandcastle-contract"] = value
}

/// Makes `change` in the job or service `name`: the `etag` it had before.
pub async fn changed(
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
