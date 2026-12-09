//! A branch advanced fast-forward with the write token: GitHub's GraphQL
//! `updateRefs` on the repository's node id, which the ordinary repository
//! read gives.

use anyhow::{Context, bail};
use reqwest::StatusCode;
use sandcastle_core::providers::Advance;
use serde_json::{Value, json};

use crate::{API_VERSION, HttpGitHub};

const UPDATE_REFS: &str =
    "mutation($input: UpdateRefsInput!) { updateRefs(input: $input) { clientMutationId } }";

impl HttpGitHub {
    /// GitHub's GraphQL API.
    pub(crate) fn graphql_url(&self) -> anyhow::Result<reqwest::Url> {
        let mut url = reqwest::Url::parse(&self.base)?;
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("{} cannot be a base", self.base))?
            .pop_if_empty()
            .push("graphql");
        Ok(url)
    }

    /// Whether the commit `tip` of `repo` contains `sha`: GitHub's compare
    /// of `sha...tip` reads `ahead` or `identical`.
    pub(crate) async fn compare_contains(
        &self,
        repo: &str,
        tip: &str,
        sha: &str,
    ) -> anyhow::Result<bool> {
        let spec = format!("{sha}...{tip}");
        let found = self.found(repo, &["compare", &spec]).await?;
        let found = found.with_context(|| format!("GET {repo} compare/{spec}: no such commit"))?;
        Ok(matches!(
            found["status"].as_str(),
            Some("ahead" | "identical")
        ))
    }

    /// Moves `branch` of `repo` from `from` to `to`, fast-forward only, with
    /// `token` alone ([`sandcastle_core::providers::GitHub::advance_branch`]).
    /// A token GitHub refuses (401) is dropped, so the next pass mints anew;
    /// the update is not sent again here. The errors name the URL and the
    /// status, never the token.
    pub(crate) async fn update_ref(
        &self,
        repo: &str,
        branch: &str,
        (from, to): (&str, &str),
        token: &str,
    ) -> anyhow::Result<Advance> {
        let Some(installations) = &self.installations else {
            bail!("only a client acting as the GitHub App moves a branch");
        };
        let found = self.found(repo, &[]).await?;
        let found = found.with_context(|| format!("GET {repo}: no such repository"))?;
        let id = found["node_id"].as_str();
        let id = id.with_context(|| format!("GET {repo}: a repository without node_id"))?;
        let url = self.graphql_url()?;
        let update = json!({
            "name": format!("refs/heads/{branch}"),
            "beforeOid": from,
            "afterOid": to,
            "force": false,
        });
        let input = json!({"repositoryId": id, "refUpdates": [update]});
        let body = json!({"query": UPDATE_REFS, "variables": {"input": input}});
        let response = self
            .client
            .post(url.clone())
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", API_VERSION)
            .header("user-agent", "sandcastle")
            .header("content-type", "application/json")
            .bearer_auth(token)
            .body(body.to_string())
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            installations.forget(token);
        }
        if status != StatusCode::OK {
            bail!("POST {url}: {status}");
        }
        let value: Value = serde_json::from_slice(&response.bytes().await?)?;
        refusal(&value).with_context(|| format!("POST {url}: updateRefs of {repo} {branch}"))
    }
}

/// What GitHub's answer of `updateRefs` says: done, or which refusal. The
/// error types are those the fake GitHub answers (GitHub documents none):
/// any other error is an error, which says nothing of whether the branch
/// moved, and a later read of the branch tells.
fn refusal(answer: &Value) -> anyhow::Result<Advance> {
    let Some(error) = answer["errors"].as_array().and_then(|e| e.first()) else {
        if answer["data"]["updateRefs"].is_object() {
            return Ok(Advance::Advanced);
        }
        bail!("an answer with neither data nor errors");
    };
    match error["type"].as_str() {
        Some("STALE_DATA") => Ok(Advance::Moved),
        Some("NOT_FAST_FORWARD") => Ok(Advance::NotFastForward),
        Some("FORBIDDEN") => Ok(Advance::Forbidden),
        kind => bail!(
            "{}: {}",
            kind.unwrap_or("an error"),
            error["message"].as_str().unwrap_or_default()
        ),
    }
}
