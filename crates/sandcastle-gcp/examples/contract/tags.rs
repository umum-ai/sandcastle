//! The instance's tag (`bootstrap/gcp/tags.tf`): whether an execution carries
//! the tag bound to its job, and whether a deleted tag key's name is free at
//! once, as an instance removed and installed again needs it.

use std::time::Duration;

use anyhow::Context;
use reqwest::Method;
use serde_json::{Value, json};

use super::{
    Checked, Verdict,
    api::escape,
    cleanup::{Scope, untag},
    recovery::{job, start},
};

pub async fn check(scope: &Scope<'_>) -> Checked {
    vec![("contract_job_tag", tagged(scope).await)]
}

async fn tagged(scope: &Scope<'_>) -> anyhow::Result<Verdict> {
    let key = key(scope).await?.map_err(anyhow::Error::msg)?;
    let value = made(
        scope,
        "tagValues",
        &json!({"parent": key, "shortName": "own"}),
    )
    .await?
    .map_err(anyhow::Error::msg)?;
    let job = job(scope, "tag", "sleep 60").await?;
    let parent = format!("//run.googleapis.com/{job}");
    let url = format!("{}/v3/tagBindings", regional(scope));
    let body = json!({"parent": parent, "tagValue": value});
    let binding = scope.api.ok(Method::POST, &url, Some(&body)).await?;
    scope.api.done(&regional(scope), "v3", binding).await?;

    let execution = start(scope, &job).await?;
    // the control: the job itself reads as tagged, so the read works
    let of_job = effective(scope, &job, &value).await?;
    anyhow::ensure!(
        carries(&of_job, &value),
        "the job itself shows no tag {value}: {of_job:?}"
    );
    let of_execution = effective(scope, &execution, &value).await?;

    untag(scope, &key).await?;
    let again = self::key(scope).await?;
    let free = match &again {
        Ok(_) => "free at once".to_owned(),
        Err(refused) => format!("not free: {refused}"),
    };
    Ok(Verdict {
        holds: carries(&of_execution, &value) && again.is_ok(),
        seen: format!(
            "the execution carries the job's tag: {}; its effective tags {of_execution:?}\nthe deleted key's name is {free}",
            carries(&of_execution, &value)
        ),
    })
}

/// Resource Manager in the suite's region: the tags bound to what runs there.
fn regional(scope: &Scope<'_>) -> String {
    format!(
        "https://{}-cloudresourcemanager.googleapis.com",
        scope.region
    )
}

fn carries(tags: &[Value], value: &str) -> bool {
    tags.iter().any(|t| t["tagValue"] == value)
}

/// The tags in effect on the Cloud Run resource `name`, read again for a
/// minute while `value` is not among them: a new binding takes a while.
async fn effective(scope: &Scope<'_>, name: &str, value: &str) -> anyhow::Result<Vec<Value>> {
    let url = format!(
        "{}/v3/effectiveTags?parent={}",
        regional(scope),
        escape(&format!("//run.googleapis.com/{name}"))
    );
    let mut tags = Vec::new();
    for _ in 0..12 {
        tags = scope.api.list(&url, "effectiveTags").await?;
        if carries(&tags, value) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    Ok(tags)
}

/// Makes the suite's tag key: its name, or what Google refused it with.
async fn key(scope: &Scope<'_>) -> anyhow::Result<Result<String, String>> {
    let body = json!({
        "parent": format!("projects/{}", scope.project),
        "shortName": format!("{}-tag", scope.prefix),
    });
    made(scope, "tagKeys", &body).await
}

/// Makes a tag key or value: its resource name, or Google's refusal.
async fn made(
    scope: &Scope<'_>,
    kind: &str,
    body: &Value,
) -> anyhow::Result<Result<String, String>> {
    let url = format!("{}/v3/{kind}", scope.bases.resources);
    let (status, answer) = scope.api.send(Method::POST, &url, Some(body)).await?;
    if !status.is_success() {
        return Ok(Err(format!("{status} {answer}")));
    }
    let done = match scope.api.done(&scope.bases.resources, "v3", answer).await {
        Ok(done) => done,
        Err(e) => return Ok(Err(format!("{e:#}"))),
    };
    let name = done["response"]["name"].as_str();
    Ok(Ok(name.context("a tag made with no name")?.to_owned()))
}
