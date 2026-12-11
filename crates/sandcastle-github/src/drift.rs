//! What the drift report writes to GitHub and reads back: a commit's
//! statuses, and the issue that lists the drift, opened, edited and pinned.

use anyhow::{Context, bail, ensure};
use reqwest::{Method, Response, StatusCode, Url};
use sandcastle_core::providers::{CombinedStatus, CommitStatus, ListedIssue, Refused};
use serde_json::{Value, json};

use crate::{
    HttpGitHub,
    comments::{definite, with_json},
    installations::Grant,
};

const PIN_ISSUE: &str =
    "mutation($input: PinIssueInput!) { pinIssue(input: $input) { issue { number } } }";

impl HttpGitHub {
    /// Sends `body` to `url` of `repo` by `method`, with a token of `grant`:
    /// only as the App.
    async fn write(
        &self,
        repo: &str,
        grant: Grant<'_>,
        (method, url): (Method, &Url),
        body: &Value,
    ) -> anyhow::Result<Response> {
        ensure!(
            self.installations.is_some(),
            "only a client acting as the GitHub App writes a status or an issue"
        );
        let request = || with_json(self.client.request(method.clone(), url.clone()), body);
        let sent = self.send(repo, grant, request).await;
        sent.with_context(|| format!("{method} {url}"))
    }

    /// Creates `status` on the commit `sha` of `repo`. [`Refused`] when
    /// GitHub's answer says none was made.
    pub(crate) async fn post_status(
        &self,
        repo: &str,
        sha: &str,
        status: &CommitStatus,
    ) -> anyhow::Result<()> {
        let url = self.repo_url(repo, &["statuses", sha])?;
        let body = json!({
            "state": status.state,
            "context": status.context,
            "description": status.description,
            "target_url": status.url,
        });
        let to = (Method::POST, &url);
        let response = self.write(repo, Grant::Status, to, &body).await?;
        let code = response.status();
        if definite(code) {
            bail!(Refused(format!("POST {url}: {code}")));
        }
        ensure!(code == StatusCode::CREATED, "POST {url}: {code}");
        Ok(())
    }

    /// The latest status of each context of the commit `sha` of `repo` and
    /// their combined state, read a page of 100 at a time.
    pub(crate) async fn read_status(
        &self,
        repo: &str,
        sha: &str,
    ) -> anyhow::Result<CombinedStatus> {
        let mut combined = CombinedStatus {
            state: String::new(),
            statuses: Vec::new(),
        };
        let rest = ["commits", sha, "status"];
        for page in 1.. {
            let page = page.to_string();
            let query = [("per_page", "100"), ("page", page.as_str())];
            let value = self.read(repo, Grant::Status, &rest, &query).await?;
            let state = value["state"].as_str().context("no combined state")?;
            combined.state = state.into();
            let listed = value["statuses"].as_array();
            let listed = listed.context("statuses that are no list")?;
            for status in listed {
                let text = |name: &str| status[name].as_str().map(str::to_owned);
                combined.statuses.push(CommitStatus {
                    state: text("state").context("a status without state")?,
                    context: text("context").context("a status without context")?,
                    description: text("description").unwrap_or_default(),
                    url: text("target_url").unwrap_or_default(),
                });
            }
            if listed.len() < 100 {
                break;
            }
        }
        Ok(combined)
    }

    /// Opens an issue of `repo`: its number. [`Refused`] when GitHub's status
    /// says none was made.
    pub(crate) async fn post_issue(
        &self,
        repo: &str,
        title: &str,
        body: &str,
    ) -> anyhow::Result<u64> {
        let url = self.repo_url(repo, &["issues"])?;
        let body = json!({"title": title, "body": body});
        let to = (Method::POST, &url);
        let response = self.write(repo, Grant::Reply, to, &body).await?;
        let status = response.status();
        if definite(status) {
            bail!(Refused(format!("POST {url}: {status}")));
        }
        ensure!(status == StatusCode::CREATED, "POST {url}: {status}");
        let issue: Value = serde_json::from_slice(&response.bytes().await?)?;
        let number = issue["number"].as_u64();
        number.with_context(|| format!("POST {url}: an issue without number"))
    }

    /// Replaces the body of `repo`'s issue `number` and opens it: `false`
    /// when it is gone. [`Refused`] when GitHub's status says the body stays.
    pub(crate) async fn patch_issue(
        &self,
        repo: &str,
        number: u64,
        body: &str,
    ) -> anyhow::Result<bool> {
        let url = self.repo_url(repo, &["issues", &number.to_string()])?;
        let body = json!({"body": body, "state": "open"});
        let to = (Method::PATCH, &url);
        let response = self.write(repo, Grant::Reply, to, &body).await?;
        match response.status() {
            StatusCode::NOT_FOUND | StatusCode::GONE => Ok(false),
            status if status.is_success() => Ok(true),
            status if definite(status) => bail!(Refused(format!("PATCH {url}: {status}"))),
            status => bail!("PATCH {url}: {status}"),
        }
    }

    /// The issues of `repo` in any state, no PR among them, read a page of
    /// 100 at a time.
    pub(crate) async fn list_issues(&self, repo: &str) -> anyhow::Result<Vec<ListedIssue>> {
        let mut all = Vec::new();
        for page in 1.. {
            let page = page.to_string();
            let query = [
                ("state", "all"),
                ("per_page", "100"),
                ("page", page.as_str()),
            ];
            let value = self.read(repo, Grant::Read, &["issues"], &query).await?;
            let listed = value.as_array().context("issues that are no list")?;
            for issue in listed.iter().filter(|i| i["pull_request"].is_null()) {
                all.push(ListedIssue {
                    number: issue["number"]
                        .as_u64()
                        .context("an issue without number")?,
                    login: issue["user"]["login"].as_str().unwrap_or_default().into(),
                    body: issue["body"].as_str().unwrap_or_default().into(),
                });
            }
            if listed.len() < 100 {
                break;
            }
        }
        Ok(all)
    }

    /// Pins `repo`'s issue `number`: `false` when GitHub answers an error of
    /// the mutation.
    pub(crate) async fn pin(&self, repo: &str, number: u64) -> anyhow::Result<bool> {
        let n = number.to_string();
        let issue = self.found(repo, &["issues", &n]).await?;
        let issue = issue.with_context(|| format!("GET {repo} issues/{n}: no such issue"))?;
        let id = issue["node_id"].as_str();
        let id = id.with_context(|| format!("GET {repo} issues/{n}: an issue without node_id"))?;
        let url = self.graphql_url()?;
        let body = json!({"query": PIN_ISSUE, "variables": {"input": {"issueId": id}}});
        let to = (Method::POST, &url);
        let response = self.write(repo, Grant::Reply, to, &body).await?;
        let status = response.status();
        ensure!(status == StatusCode::OK, "POST {url}: {status}");
        let answer: Value = serde_json::from_slice(&response.bytes().await?)?;
        if answer["errors"].as_array().is_some_and(|e| !e.is_empty()) {
            return Ok(false);
        }
        ensure!(
            answer["data"]["pinIssue"]["issue"].is_object(),
            "POST {url}: pinIssue of {repo}#{n}: an answer with neither data nor errors"
        );
        Ok(true)
    }
}
