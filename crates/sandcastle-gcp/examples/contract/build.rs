//! Cloud Build's point: `builds.list`'s filter `tags="…"` (the adapter's
//! `find`) answers the build of that tag, and only builds of it.

use std::time::Duration;

use anyhow::Context;
use reqwest::Method;
use serde_json::json;

use super::{Verdict, api::escape, cleanup::Scope};

/// Submits a build that pushes nothing and stages no source, tagged with a
/// tag of the run; lists by that tag and by another.
pub async fn check(
    scope: &Scope<'_>,
    base: &str,
    run: &str,
) -> anyhow::Result<Vec<(&'static str, Verdict)>> {
    let Scope {
        api,
        project,
        region,
        prefix,
        ..
    } = scope;
    let parent = format!("projects/{project}/locations/{region}");
    let tag = format!("{prefix}-{run}");
    let body = json!({
        "steps": [{"name": "mirror.gcr.io/library/busybox:latest", "args": ["true"]}],
        "options": {"logging": "CLOUD_LOGGING_ONLY"},
        "tags": [tag],
        "timeout": "120s",
    });
    let url = format!("{base}/v1/{parent}/builds");
    let created = api.ok(Method::POST, &url, Some(&body)).await?;
    let id = created["metadata"]["build"]["id"]
        .as_str()
        .context("no build id")?
        .to_owned();
    // the adapter's filter, as `CloudBuild::find` sends it
    let by = |t: &str| format!("{url}?filter={}", escape(&format!("tags=\"{t}\"")));
    let mut ids = Vec::new();
    for _ in 0..12 {
        let listed = api.ok(Method::GET, &by(&tag), None).await?;
        ids = (listed["builds"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter())
        .filter_map(|b| b["id"].as_str().map(String::from))
        .collect();
        if !ids.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    let other = api
        .ok(Method::GET, &by(&format!("{tag}-none")), None)
        .await?;
    let others = other["builds"].as_array().map_or(0, Vec::len);
    Ok(vec![(
        "builds-tag-filter",
        Verdict {
            holds: ids == [id.clone()] && others == 0,
            seen: format!(
                "build {id}: the filter by its tag listed {ids:?}, by another tag {others} builds"
            ),
        },
    )])
}
