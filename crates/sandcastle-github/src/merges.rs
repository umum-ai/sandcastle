//! What a merge commit of a pull request's roots needs of GitHub: the PR's
//! test merge, a commit's tree and parents, and a commit created with the
//! write token, which moves no ref.

use anyhow::{Context, bail};
use reqwest::StatusCode;
use sandcastle_core::providers::{GitCommit, NewCommit, TestMerge};
use serde_json::{Value, json};

use crate::{API_VERSION, HttpGitHub, installations::Grant};

impl HttpGitHub {
    /// GETs `/repos/{repo}/{rest...}` as JSON with the read token: `None`
    /// for 404.
    pub(crate) async fn found(&self, repo: &str, rest: &[&str]) -> anyhow::Result<Option<Value>> {
        let response = self.get(repo, rest).await?;
        match response.status() {
            StatusCode::NOT_FOUND => Ok(None),
            status if status.is_success() => {
                Ok(Some(serde_json::from_slice(&response.bytes().await?)?))
            }
            status => bail!("GET {repo} {}: {status}", rest.join("/")),
        }
    }

    pub(crate) async fn read_test_merge(
        &self,
        repo: &str,
        number: u64,
    ) -> anyhow::Result<Option<TestMerge>> {
        let number = number.to_string();
        let Some(pull) = self.found(repo, &["pulls", &number]).await? else {
            return Ok(None);
        };
        let what = || format!("GET {repo} pulls/{number}");
        Ok(Some(TestMerge {
            head: (pull["head"]["sha"].as_str())
                .with_context(|| format!("{}: a PR without head.sha", what()))?
                .into(),
            mergeable: pull["mergeable"].as_bool(),
            commit: pull["merge_commit_sha"].as_str().map(str::to_owned),
        }))
    }

    pub(crate) async fn read_git_commit(
        &self,
        repo: &str,
        sha: &str,
    ) -> anyhow::Result<Option<GitCommit>> {
        let Some(commit) = self.found(repo, &["git", "commits", sha]).await? else {
            return Ok(None);
        };
        let what = || format!("GET {repo} git/commits/{sha}");
        let tree = commit["tree"]["sha"].as_str();
        let parents = commit["parents"].as_array();
        let parents = parents.with_context(|| format!("{}: no parents", what()))?;
        Ok(Some(GitCommit {
            tree: tree.with_context(|| format!("{}: no tree", what()))?.into(),
            parents: (parents.iter())
                .map(|p| p["sha"].as_str().map(str::to_owned))
                .collect::<Option<_>>()
                .with_context(|| format!("{}: a parent without sha", what()))?,
        }))
    }

    /// The write token for `repo`, limited to those of `writable` on
    /// `repo`'s installation: held while it lives, else minted.
    pub(crate) async fn mint_write(
        &self,
        repo: &str,
        writable: &[String],
    ) -> anyhow::Result<String> {
        let Some(installations) = &self.installations else {
            bail!("only a client acting as the GitHub App mints the write token");
        };
        let grant = Grant::Write(writable);
        installations
            .token(&self.client, &self.base, repo, grant)
            .await
    }

    /// Creates `commit` in `repo` with `token` alone: its SHA. A token
    /// GitHub refuses (401) is dropped, so the next pass mints anew; the
    /// commit is not sent again here. The errors name the URL and the
    /// status, never the token.
    pub(crate) async fn post_commit(
        &self,
        repo: &str,
        commit: &NewCommit<'_>,
        token: &str,
    ) -> anyhow::Result<String> {
        let Some(installations) = &self.installations else {
            bail!("only a client acting as the GitHub App creates a commit");
        };
        let url = self.repo_url(repo, &["git", "commits"])?;
        let body =
            json!({"message": commit.message, "tree": commit.tree, "parents": commit.parents});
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
        if status != StatusCode::CREATED {
            bail!("POST {url}: {status}");
        }
        let value: Value = serde_json::from_slice(&response.bytes().await?)?;
        let sha = value["sha"].as_str();
        Ok(sha
            .with_context(|| format!("POST {url}: a commit without sha"))?
            .into())
    }
}
