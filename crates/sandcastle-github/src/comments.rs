//! The bot's calls: an issue's comments, a new comment, an edit, a
//! collaborator's permission, each with the installation token of its
//! repository.

use std::sync::Arc;

use anyhow::{Context, bail};
use async_trait::async_trait;
use sandcastle_core::providers::{IssueComment, IssueComments, Refused};
use serde_json::Value;

use crate::{API_VERSION, HttpGitHub, installations::Grant};

impl HttpGitHub {
    /// Posts the issue comment `body` on `repo`'s issue `number`; returns the
    /// new comment's id.
    ///
    /// # Errors
    ///
    /// When the request fails or GitHub refuses it ([`Refused`] only for a
    /// status that says nothing was made, [`definite`]). The errors name
    /// the URL and the status, never the token.
    pub async fn comment(&self, repo: &str, number: u64, body: &str) -> anyhow::Result<u64> {
        let url = format!("{}/repos/{repo}/issues/{number}/comments", self.base);
        let response = self
            .send(repo, Grant::Reply, || {
                with_body(self.client.post(&url), body)
            })
            .await
            .with_context(|| format!("POST {url}"))?;
        let status = response.status();
        if definite(status) {
            return Err(Refused(format!("POST {url}: {status}")).into());
        }
        if !status.is_success() {
            bail!("POST {url}: {status}, the comment may still be made");
        }
        let value: Value = serde_json::from_slice(&response.bytes().await?)?;
        value["id"].as_u64().context("a comment without id")
    }

    /// Replaces the body of `repo`'s issue comment `id` with `body` (the
    /// bot may edit only its own comments).
    ///
    /// # Errors
    ///
    /// As [`HttpGitHub::comment`]'s.
    pub async fn edit_comment(&self, repo: &str, id: u64, body: &str) -> anyhow::Result<()> {
        let url = format!("{}/repos/{repo}/issues/comments/{id}", self.base);
        let response = self
            .send(repo, Grant::Reply, || {
                with_body(self.client.patch(&url), body)
            })
            .await
            .with_context(|| format!("PATCH {url}"))?;
        let status = response.status();
        if definite(status) {
            return Err(Refused(format!("PATCH {url}: {status}")).into());
        }
        if !status.is_success() {
            bail!("PATCH {url}: {status}, the edit may still be made");
        }
        Ok(())
    }

    /// `login`'s collaborator permission on `repo` (`admin`, `write`,
    /// `read` or `none`).
    ///
    /// # Errors
    ///
    /// When the read fails or its answer holds no permission.
    pub async fn permission(&self, repo: &str, login: &str) -> anyhow::Result<String> {
        let value = self
            .read(
                repo,
                Grant::Read,
                &["collaborators", login, "permission"],
                &[],
            )
            .await?;
        let permission = value["permission"].as_str();
        permission
            .map(str::to_owned)
            .context("a permission without permission")
    }

    /// Every comment of `repo`'s issue `number`, oldest first, read a page
    /// of 100 at a time.
    ///
    /// # Errors
    ///
    /// When a page cannot be read.
    pub async fn comments(&self, repo: &str, number: u64) -> anyhow::Result<Vec<IssueComment>> {
        let mut all = Vec::new();
        for page in 1.. {
            let number = number.to_string();
            let page = page.to_string();
            let query = [("per_page", "100"), ("page", page.as_str())];
            let value = self
                .read(repo, Grant::Read, &["issues", &number, "comments"], &query)
                .await?;
            let listed = value.as_array().context("comments that are no list")?;
            for c in listed {
                all.push(IssueComment {
                    id: c["id"].as_u64().context("a comment without id")?,
                    login: c["user"]["login"].as_str().unwrap_or_default().into(),
                    bot: c["user"]["type"] == "Bot",
                    body: c["body"].as_str().unwrap_or_default().into(),
                });
            }
            if listed.len() < 100 {
                break;
            }
        }
        Ok(all)
    }

    /// GETs `/repos/{repo}/{rest...}?{query}` as JSON, with a token of
    /// `grant`. The errors name the URL and the status, never the token.
    pub(crate) async fn read(
        &self,
        repo: &str,
        grant: Grant<'_>,
        rest: &[&str],
        query: &[(&str, &str)],
    ) -> anyhow::Result<Value> {
        let mut url = self.repo_url(repo, rest)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let response = self
            .send(repo, grant, || {
                self.client
                    .get(url.clone())
                    .header("accept", "application/vnd.github+json")
                    .header("x-github-api-version", API_VERSION)
                    .header("user-agent", "sandcastle")
            })
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = response.status();
        if !status.is_success() {
            bail!("GET {url}: {status}");
        }
        Ok(serde_json::from_slice(&response.bytes().await?)?)
    }
}

/// A comment's write: `{"body": …}` as JSON.
fn with_body(request: reqwest::RequestBuilder, body: &str) -> reqwest::RequestBuilder {
    with_json(request, &serde_json::json!({ "body": body }))
}

/// `request` with GitHub's API headers and `body` as its JSON.
pub fn with_json(request: reqwest::RequestBuilder, body: &Value) -> reqwest::RequestBuilder {
    request
        .header("accept", "application/vnd.github+json")
        .header("x-github-api-version", API_VERSION)
        .header("user-agent", "sandcastle")
        .header("content-type", "application/json")
        .body(body.to_string())
}

/// GitHub's issue comments as the GitHub App's bot: [`HttpGitHub`] with the
/// App's key, the same client the rest of the process reads GitHub with.
pub struct Bot {
    pub github: Arc<HttpGitHub>,
    /// The bot account's login (`<app-slug>[bot]`), the settings' `github.bot`.
    pub login: String,
}

#[async_trait]
impl IssueComments for Bot {
    fn login(&self) -> &str {
        &self.login
    }

    async fn permission(&self, repo: &str, login: &str) -> anyhow::Result<String> {
        self.github.permission(repo, login).await
    }

    async fn comments(&self, repo: &str, number: u64) -> anyhow::Result<Vec<IssueComment>> {
        self.github.comments(repo, number).await
    }

    async fn post(&self, repo: &str, number: u64, body: &str) -> anyhow::Result<u64> {
        self.github.comment(repo, number, body).await
    }

    async fn edit(&self, repo: &str, id: u64, body: &str) -> anyhow::Result<()> {
        self.github.edit_comment(repo, id, body).await
    }
}

/// Whether an error `status` of a write says it was not made: a client error
/// but a timeout (408), or 503. A timeout (408, 504), a gateway's error
/// (502) or another server error may come after the write was made.
pub fn definite(status: reqwest::StatusCode) -> bool {
    use reqwest::StatusCode as S;
    (status.is_client_error() && status != S::REQUEST_TIMEOUT) || status == S::SERVICE_UNAVAILABLE
}
