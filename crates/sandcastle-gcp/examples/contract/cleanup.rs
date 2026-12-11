//! What the suite makes carries its name prefix, and only that is removed: a
//! run begins by removing what an earlier broken run left under it, and ends
//! by removing what it made. The kinds it makes: Cloud Run jobs (their
//! executions go with them) and services, a tag key with its values, a service
//! account with its grant in the project, Artifact Registry repositories (their
//! images go with them) and Cloud Storage buckets (emptied first). Its Cloud Build
//! builds stay in the build history, which keeps every build; they push no
//! image and stage no source.

use std::time::Duration;

use anyhow::bail;
use reqwest::{Method, StatusCode};

use super::{
    api::{Api, Bases, escape},
    grants,
};

/// Where the suite works.
pub struct Scope<'a> {
    pub api: &'a Api,
    pub bases: &'a Bases,
    pub project: &'a str,
    pub region: &'a str,
    /// The prefix of every name the suite gives.
    pub prefix: &'a str,
}

/// The last segment of a resource name.
fn last(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// Cloud Run's kinds the suite makes: as a removal names one, and its list.
const RUN: [(&str, &str); 2] = [("job", "jobs"), ("service", "services")];

/// The resource names the list `url` answers under `field` whose last
/// segment is under the prefix.
async fn names(api: &Api, url: &str, field: &str, prefix: &str) -> anyhow::Result<Vec<String>> {
    let listed = api.list(url, field).await?;
    let names = listed.iter().filter_map(|item| item["name"].as_str());
    Ok(names
        .filter(|name| last(name).starts_with(prefix))
        .map(String::from)
        .collect())
}

/// Whether `url` still answers a get. Resource Manager refuses what is not
/// there with 403, not 404 ("or it may not exist").
async fn there(api: &Api, url: &str) -> anyhow::Result<bool> {
    let (status, answer) = api.send(Method::GET, url, None).await?;
    match status {
        StatusCode::NOT_FOUND | StatusCode::FORBIDDEN => Ok(false),
        s if s.is_success() => Ok(true),
        s => bail!("GET {url}: {s}: {answer}"),
    }
}

/// The project's tag keys (`tagKeys/<id>`) whose short name is under the
/// prefix, each read by itself: the list names a deleted one for a while.
async fn keys(scope: &Scope<'_>) -> anyhow::Result<Vec<String>> {
    let base = format!("{}/v3", scope.bases.resources);
    let url = format!("{base}/tagKeys?parent=projects/{}", escape(scope.project));
    let mut keys = Vec::new();
    for key in scope.api.list(&url, "tagKeys").await? {
        let under = (key["shortName"].as_str()).is_some_and(|n| n.starts_with(scope.prefix));
        if let Some(name) = key["name"].as_str().filter(|_| under)
            && there(scope.api, &format!("{base}/{name}")).await?
        {
            keys.push(name.to_owned());
        }
    }
    Ok(keys)
}

/// Removes the tag key `key` with its values and what they are bound to in
/// the suite's region: its one job, deleted first, takes its binding along.
pub async fn untag(scope: &Scope<'_>, key: &str) -> anyhow::Result<()> {
    let job = format!(
        "projects/{}/locations/{}/jobs/{}-tag",
        scope.project, scope.region, scope.prefix
    );
    gone(scope, &scope.bases.run, "v2", &job).await?;
    let url = format!("{}/v3/tagValues?parent={key}", scope.bases.resources);
    for value in scope.api.list(&url, "tagValues").await? {
        if let Some(name) = value["name"].as_str() {
            gone(scope, &scope.bases.resources, "v3", name).await?;
        }
    }
    gone(scope, &scope.bases.resources, "v3", key).await
}

/// Deletes `name` and waits for its end; a refusal is tried again for two
/// minutes, since a value stays in use until its job's binding is gone.
pub async fn gone(scope: &Scope<'_>, base: &str, version: &str, name: &str) -> anyhow::Result<()> {
    let url = format!("{base}/{version}/{name}");
    let mut refused = String::new();
    for _ in 0..24 {
        let (status, answer) = scope.api.send(Method::DELETE, &url, None).await?;
        if status == StatusCode::NOT_FOUND {
            return Ok(());
        }
        if status.is_success() {
            match scope.api.done(base, version, answer).await {
                Ok(_) => return Ok(()),
                Err(e) => refused = format!("{e:#}"),
            }
        } else {
            refused = format!("{status}: {answer}");
            if !there(scope.api, &url).await? {
                return Ok(());
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    bail!("DELETE {url}: refused for two minutes: {refused}")
}

/// Removes every job, service, tag key, service account, repository and bucket
/// under the prefix, each named in the answer as `<kind> <name>`.
pub async fn sweep(scope: &Scope<'_>) -> anyhow::Result<Vec<String>> {
    let Scope {
        api,
        bases,
        project,
        region,
        prefix,
    } = scope;
    let parent = format!("projects/{project}/locations/{region}");
    // first: what a removal that breaks leaves behind holds no rights
    let mut removed = grants::revoke(scope).await?;

    for (kind, kinds) in RUN {
        let url = format!("{}/v2/{parent}/{kinds}", bases.run);
        for name in names(api, &url, kinds, prefix).await? {
            let operation = api.delete(&format!("{}/v2/{name}", bases.run)).await?;
            if !operation.is_null() {
                api.done(&bases.run, "v2", operation).await?;
            }
            removed.push(format!("{kind} {name}"));
        }
    }
    for key in keys(scope).await? {
        untag(scope, &key).await?;
        removed.push(format!("tag key {key}"));
    }

    let url = format!("{}/v1/{parent}/repositories", bases.artifacts);
    for name in api
        .list(&url, "repositories")
        .await?
        .iter()
        .filter_map(|r| r["name"].as_str())
    {
        if last(name).starts_with(prefix) {
            let operation = api
                .delete(&format!("{}/v1/{name}", bases.artifacts))
                .await?;
            if !operation.is_null() {
                api.done(&bases.artifacts, "v1", operation).await?;
            }
            removed.push(format!("repository {name}"));
        }
    }

    let url = format!(
        "{}/storage/v1/b?project={}&prefix={}",
        bases.storage,
        escape(project),
        escape(prefix)
    );
    for bucket in api
        .list(&url, "items")
        .await?
        .iter()
        .filter_map(|b| b["name"].as_str())
    {
        let objects = format!("{}/storage/v1/b/{bucket}/o", bases.storage);
        for object in api
            .list(&objects, "items")
            .await?
            .iter()
            .filter_map(|o| o["name"].as_str())
        {
            api.delete(&format!("{objects}/{}", escape(object))).await?;
        }
        api.delete(&format!("{}/storage/v1/b/{bucket}", bases.storage))
            .await?;
        removed.push(format!("bucket {bucket}"));
    }
    Ok(removed)
}

/// The names under the prefix still there: none once [`sweep`] ran.
pub async fn left(scope: &Scope<'_>) -> anyhow::Result<Vec<String>> {
    let Scope {
        api,
        bases,
        project,
        region,
        prefix,
    } = scope;
    let parent = format!("projects/{project}/locations/{region}");
    let mut left = keys(scope).await?;
    let (accounts, granted) = grants::held(scope).await?;
    left.extend(accounts);
    if granted {
        left.push(format!("grants in {project}"));
    }
    for (_, kinds) in RUN {
        let url = format!("{}/v2/{parent}/{kinds}", bases.run);
        left.extend(names(api, &url, kinds, prefix).await?);
    }
    let url = format!("{}/v1/{parent}/repositories", bases.artifacts);
    left.extend(names(api, &url, "repositories", prefix).await?);
    let url = format!(
        "{}/storage/v1/b?project={}&prefix={}",
        bases.storage,
        escape(project),
        escape(prefix)
    );
    let buckets = api.list(&url, "items").await?;
    left.extend(
        buckets
            .iter()
            .filter_map(|b| b["name"].as_str())
            .map(String::from),
    );
    Ok(left)
}
