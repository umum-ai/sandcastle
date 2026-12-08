//! What the suite makes carries its name prefix, and only that is removed: a
//! run begins by removing what an earlier broken run left under it, and ends
//! by removing what it made. The kinds it makes: Cloud Run jobs (their
//! executions go with them), Artifact Registry repositories (their images go
//! with them) and Cloud Storage buckets (emptied first). Its Cloud Build
//! builds stay in the build history, which keeps every build; they push no
//! image and stage no source.

use super::api::{Api, Bases, escape};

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

/// Removes every job, repository and bucket under the prefix, each named in
/// the answer as `<kind> <name>`.
pub async fn sweep(scope: &Scope<'_>) -> anyhow::Result<Vec<String>> {
    let Scope {
        api,
        bases,
        project,
        region,
        prefix,
    } = scope;
    let parent = format!("projects/{project}/locations/{region}");
    let mut removed = Vec::new();

    let jobs = api
        .list(&format!("{}/v2/{parent}/jobs", bases.run), "jobs")
        .await?;
    for name in jobs.iter().filter_map(|j| j["name"].as_str()) {
        if last(name).starts_with(prefix) {
            let operation = api.delete(&format!("{}/v2/{name}", bases.run)).await?;
            if !operation.is_null() {
                api.done(&bases.run, "v2", operation).await?;
            }
            removed.push(format!("job {name}"));
        }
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
    let mut names = Vec::new();
    let jobs = api
        .list(&format!("{}/v2/{parent}/jobs", bases.run), "jobs")
        .await?;
    let url = format!("{}/v1/{parent}/repositories", bases.artifacts);
    let repositories = api.list(&url, "repositories").await?;
    for item in jobs.iter().chain(&repositories) {
        if let Some(name) = item["name"]
            .as_str()
            .filter(|n| last(n).starts_with(prefix))
        {
            names.push(name.to_owned());
        }
    }
    let url = format!(
        "{}/storage/v1/b?project={}&prefix={}",
        bases.storage,
        escape(project),
        escape(prefix)
    );
    let buckets = api.list(&url, "items").await?;
    names.extend(
        buckets
            .iter()
            .filter_map(|b| b["name"].as_str())
            .map(String::from),
    );
    Ok(names)
}
