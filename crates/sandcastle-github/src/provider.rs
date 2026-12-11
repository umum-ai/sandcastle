//! The `GitHub` provider over the REST API: the repository contents, refs,
//! pull requests and checkouts sandcastle reads, each with the installation
//! token of its repository when the client has the App's key.

use std::path::Path;

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::StatusCode;
use sandcastle_core::answer::Answer;
use sandcastle_core::providers::{
    CombinedStatus, CommitStatus, GitCommit, GitHub, Issue, ListedIssue, NewCommit, OpenPull,
    PullFile, PullHead, PullRevision, TestMerge,
};
use serde_json::Value;

use crate::{HttpGitHub, installations::Grant, unpack};

#[async_trait]
impl GitHub for HttpGitHub {
    async fn default_branch(&self, repo: &str) -> anyhow::Result<String> {
        let Answer { status, body, .. } = self.asked(repo, &[], false).await?;
        if !status.is_success() {
            bail!("GET {repo}: {status} {}", String::from_utf8_lossy(&body));
        }
        let value: Value = serde_json::from_slice(&body)?;
        value["default_branch"]
            .as_str()
            .map(str::to_owned)
            .with_context(|| format!("{repo} has no default_branch"))
    }

    async fn resolve(&self, repo: &str, reference: &str) -> anyhow::Result<Option<String>> {
        // `commits/{ref}` takes a branch or a SHA; GitHub answers 422 for a ref
        // that names no commit, and 404 for one it cannot find.
        let path = format!("{repo} commits/{reference}");
        let Answer { status, body, .. } = self.asked(repo, &["commits", reference], false).await?;
        match status {
            StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY => Ok(None),
            status if status.is_success() => {
                let value: Value = serde_json::from_slice(&body)?;
                let sha = value["sha"].as_str().context("a commit without sha")?;
                Ok(Some(sha.into()))
            }
            status => bail!("GET {path}: {status}"),
        }
    }

    async fn branch(&self, repo: &str, name: &str) -> anyhow::Result<Option<String>> {
        // `branches/{name}` finds only a branch: 404 for a SHA or anything else
        let path = format!("{repo} branches/{name}");
        let response = self.get(repo, &["branches", name]).await?;
        match response.status() {
            StatusCode::NOT_FOUND => Ok(None),
            status if status.is_success() => {
                let value: Value = serde_json::from_slice(&response.bytes().await?)?;
                let sha = value["commit"]["sha"].as_str();
                Ok(Some(sha.context("a branch without commit.sha")?.into()))
            }
            status => bail!("GET {path}: {status}"),
        }
    }

    async fn pull_request(&self, repo: &str, number: u64) -> anyhow::Result<Option<PullHead>> {
        // `pulls/{n}` of any state; 404 for a number of no PR (an issue's too)
        let number = number.to_string();
        let path = format!("{repo} pulls/{number}");
        let response = self.get(repo, &["pulls", &number]).await?;
        let value: Value = match response.status() {
            StatusCode::NOT_FOUND => return Ok(None),
            status if status.is_success() => serde_json::from_slice(&response.bytes().await?)?,
            status => bail!("GET {path}: {status}"),
        };
        head_of(&value)
            .map(Some)
            .with_context(|| format!("GET {path}"))
    }

    async fn pull_revision(&self, repo: &str, number: u64) -> anyhow::Result<Option<PullRevision>> {
        let number = number.to_string();
        let path = format!("{repo} pulls/{number}");
        let response = self.get(repo, &["pulls", &number]).await?;
        let value: Value = match response.status() {
            StatusCode::NOT_FOUND => return Ok(None),
            status if status.is_success() => serde_json::from_slice(&response.bytes().await?)?,
            status => bail!("GET {path}: {status}"),
        };
        let head = head_of(&value).with_context(|| format!("GET {path}"))?;
        let base = value["base"]["ref"].as_str();
        Ok(Some(PullRevision {
            head: head.sha,
            fork: head.fork,
            base: base
                .with_context(|| format!("GET {path}: a PR without base.ref"))?
                .into(),
            changed_files: value["changed_files"]
                .as_u64()
                .with_context(|| format!("GET {path}: a PR without changed_files"))?,
            merged: value["merged"].as_bool().unwrap_or(false),
            closed: value["state"] == "closed" && value["merged"] != true,
            merge_commit: (value["merged"] == true)
                .then(|| value["merge_commit_sha"].as_str().map(str::to_owned))
                .flatten(),
        }))
    }

    async fn pull_files(&self, repo: &str, number: u64) -> anyhow::Result<Vec<PullFile>> {
        // every page of 100, as GitHub lists them; a short page is the last
        let mut all = Vec::new();
        for page in 1.. {
            let mut url = self.repo_url(repo, &["pulls", &number.to_string(), "files"])?;
            url.query_pairs_mut()
                .append_pair("per_page", "100")
                .append_pair("page", &page.to_string());
            let response = self
                .send(repo, Grant::Read, || {
                    self.client
                        .get(url.clone())
                        .header("accept", "application/vnd.github+json")
                        .header("user-agent", "sandcastle")
                })
                .await
                .with_context(|| format!("GET {url}"))?;
            let status = response.status();
            if !status.is_success() {
                bail!("GET {url}: {status}");
            }
            let value: Value = serde_json::from_slice(&response.bytes().await?)?;
            let listed = value
                .as_array()
                .with_context(|| format!("GET {url}: files that are no list"))?;
            for file in listed {
                let filename = file["filename"].as_str();
                all.push(PullFile {
                    filename: filename
                        .with_context(|| format!("GET {url}: a file without filename"))?
                        .into(),
                    previous_filename: file["previous_filename"].as_str().map(str::to_owned),
                });
            }
            if listed.len() < 100 {
                break;
            }
        }
        Ok(all)
    }

    async fn open_pulls(&self, repo: &str) -> anyhow::Result<Vec<OpenPull>> {
        // every page of 100, newest first; a short page is the last
        let mut all = Vec::new();
        for page in 1.. {
            let mut url = self.repo_url(repo, &["pulls"])?;
            url.query_pairs_mut()
                .append_pair("state", "open")
                .append_pair("per_page", "100")
                .append_pair("page", &page.to_string());
            let response = self
                .send(repo, Grant::Read, || {
                    self.client
                        .get(url.clone())
                        .header("accept", "application/vnd.github+json")
                        .header("user-agent", "sandcastle")
                })
                .await
                .with_context(|| format!("GET {url}"))?;
            let status = response.status();
            if !status.is_success() {
                bail!("GET {url}: {status}");
            }
            let value: Value = serde_json::from_slice(&response.bytes().await?)?;
            let listed = value
                .as_array()
                .with_context(|| format!("GET {url}: pull requests that are no list"))?;
            for pull in listed {
                let number = pull["number"].as_u64();
                all.push(OpenPull {
                    number: number.with_context(|| format!("GET {url}: a PR without number"))?,
                    head: head_of(pull).with_context(|| format!("GET {url}"))?,
                    body: pull["body"].as_str().unwrap_or_default().into(),
                });
            }
            if listed.len() < 100 {
                break;
            }
        }
        Ok(all)
    }

    async fn issue(&self, repo: &str, number: u64) -> anyhow::Result<Option<Issue>> {
        // `issues/{n}` answers for an issue and a PR alike, a PR with its
        // `pull_request`; 404 for no such number or a repository not shown,
        // 410 for an issue deleted (or a repository without issues)
        let number = number.to_string();
        let response = self.get(repo, &["issues", &number]).await?;
        let value: Value = match response.status() {
            StatusCode::NOT_FOUND | StatusCode::GONE => return Ok(None),
            status if status.is_success() => serde_json::from_slice(&response.bytes().await?)?,
            status => bail!("GET {repo} issues/{number}: {status}"),
        };
        Ok(Some(Issue {
            pull: value.get("pull_request").is_some_and(|p| !p.is_null()),
            open: value["state"] == "open",
        }))
    }

    async fn fetch(&self, repo: &str, sha: &str, dest: &Path) -> anyhow::Result<()> {
        let path = format!("{repo} tarball/{sha}");
        let Answer { status, body, .. } = self.asked(repo, &["tarball", sha], true).await?;
        if !status.is_success() {
            bail!("GET {path}: {status}");
        }
        unpack(&body, dest).with_context(|| format!("unpacking {repo}@{sha}"))
    }

    async fn file(&self, repo: &str, sha: &str, path: &str) -> anyhow::Result<Option<Vec<u8>>> {
        // `contents/{path}?ref={sha}`, raw: the file's bytes; 404 when
        // nothing is there; a directory's listing comes as JSON whatever the
        // raw media type asks, and is no file
        let parts: Vec<&str> = std::iter::once("contents")
            .chain(path.split('/').filter(|s| !s.is_empty()))
            .collect();
        let mut url = self.repo_url(repo, &parts)?;
        url.query_pairs_mut().append_pair("ref", sha);
        let response = self
            .send(repo, Grant::Read, || {
                self.client
                    .get(url.clone())
                    .header("accept", "application/vnd.github.raw+json")
                    .header("user-agent", "sandcastle")
            })
            .await
            .with_context(|| format!("GET {url}"))?;
        match response.status() {
            StatusCode::NOT_FOUND => Ok(None),
            status if status.is_success() => {
                let json = response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.split(';').next())
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"));
                if json {
                    Ok(None)
                } else {
                    Ok(Some(response.bytes().await?.to_vec()))
                }
            }
            status => bail!("GET {url}: {status}"),
        }
    }

    async fn user(&self, token: &str) -> anyhow::Result<Option<String>> {
        let url = format!("{}/user", self.base);
        // The errors name the URL and the status, never the token or GitHub's body.
        let response = self
            .client
            .get(&url)
            .bearer_auth(token)
            .header("accept", "application/vnd.github+json")
            .header("user-agent", "sandcastle")
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        match response.status() {
            StatusCode::UNAUTHORIZED => Ok(None),
            status if status.is_success() => {
                let value: Value = serde_json::from_slice(&response.bytes().await?)?;
                let login = value["login"].as_str().context("a user without login")?;
                Ok(Some(login.into()))
            }
            status => bail!("GET {url}: {status}"),
        }
    }

    fn authorize_url(
        &self,
        state: &str,
        challenge: &str,
        redirect_uri: &str,
    ) -> anyhow::Result<String> {
        let app = self.app()?;
        let url = reqwest::Url::parse_with_params(
            &format!("{}/login/oauth/authorize", app.web),
            [
                ("client_id", app.client_id.as_str()),
                ("redirect_uri", redirect_uri),
                ("state", state),
                ("code_challenge", challenge),
                ("code_challenge_method", "S256"),
            ],
        )?;
        Ok(url.into())
    }

    /// All of them, unless this client holds an execution's token
    /// ([`HttpGitHub::with_token`]): then only those it was minted for.
    async fn test_merge(&self, repo: &str, number: u64) -> anyhow::Result<Option<TestMerge>> {
        self.read_test_merge(repo, number).await
    }

    async fn git_commit(&self, repo: &str, sha: &str) -> anyhow::Result<Option<GitCommit>> {
        self.read_git_commit(repo, sha).await
    }

    async fn write_token(&self, repo: &str, writable: &[String]) -> anyhow::Result<String> {
        self.mint_write(repo, writable).await
    }

    async fn run_token(&self, repo: &str) -> anyhow::Result<String> {
        let Some(installations) = &self.installations else {
            anyhow::bail!("only a client acting as the GitHub App mints a root run's token");
        };
        let repos = [repo.to_owned()];
        installations.scoped(&self.client, &self.base, &repos).await
    }

    async fn create_commit(
        &self,
        repo: &str,
        commit: &NewCommit<'_>,
        token: &str,
    ) -> anyhow::Result<String> {
        self.post_commit(repo, commit, token).await
    }

    async fn advance_branch(
        &self,
        repo: &str,
        branch: &str,
        from: &str,
        to: &str,
        token: &str,
    ) -> anyhow::Result<sandcastle_core::providers::Advance> {
        self.update_ref(repo, branch, (from, to), token).await
    }

    async fn contains(&self, repo: &str, tip: &str, sha: &str) -> anyhow::Result<bool> {
        self.compare_contains(repo, tip, sha).await
    }

    async fn set_status(&self, repo: &str, sha: &str, status: &CommitStatus) -> anyhow::Result<()> {
        self.post_status(repo, sha, status).await
    }

    async fn combined_status(&self, repo: &str, sha: &str) -> anyhow::Result<CombinedStatus> {
        self.read_status(repo, sha).await
    }

    async fn open_issue(&self, repo: &str, title: &str, body: &str) -> anyhow::Result<u64> {
        self.post_issue(repo, title, body).await
    }

    async fn edit_issue(&self, repo: &str, number: u64, body: &str) -> anyhow::Result<bool> {
        self.patch_issue(repo, number, body).await
    }

    async fn issues(&self, repo: &str) -> anyhow::Result<Vec<ListedIssue>> {
        self.list_issues(repo).await
    }

    async fn pin_issue(&self, repo: &str, number: u64) -> anyhow::Result<bool> {
        self.pin(repo, number).await
    }

    fn covers(&self, repos: &[String]) -> bool {
        self.scope
            .as_ref()
            .is_none_or(|scope| repos.iter().all(|r| scope.covers(r)))
    }

    /// Whether GitHub answered this execution's token 401 or 403.
    fn refused(&self) -> bool {
        self.scope
            .as_ref()
            .is_some_and(|scope| scope.refused.load(std::sync::atomic::Ordering::SeqCst))
    }

    async fn exchange_code(
        &self,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> anyhow::Result<String> {
        let app = self.app()?;
        let url = format!("{}/login/oauth/access_token", app.web);
        // The errors name the URL, the status and GitHub's error code, never
        // the code, the verifier, the secret, the token or GitHub's text.
        let response = self
            .client
            .post(&url)
            .header("accept", "application/json")
            .header("user-agent", "sandcastle")
            .form(&[
                ("client_id", app.client_id.as_str()),
                ("client_secret", app.secret.as_str()),
                ("code", code),
                ("redirect_uri", redirect_uri),
                ("code_verifier", verifier),
            ])
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        let status = response.status();
        if !status.is_success() {
            bail!("POST {url}: {status}");
        }
        let value: Value = serde_json::from_slice(&response.bytes().await?)
            .map_err(|_| anyhow::anyhow!("POST {url}: an answer that is not JSON"))?;
        // GitHub answers a refused code with 200 and an error code.
        if let Some(error) = value.get("error") {
            let error = error
                .as_str()
                .filter(|e| e.bytes().all(|c| c.is_ascii_lowercase() || c == b'_'));
            bail!(
                "POST {url}: GitHub refused the code: {}",
                error.unwrap_or("an error")
            );
        }
        match value["access_token"].as_str() {
            Some(token) if !token.is_empty() => Ok(token.into()),
            _ => bail!("POST {url}: an answer without access_token"),
        }
    }
}

/// The head of the PR `value` as GitHub shapes it: `head.sha`, `head.ref`
/// and whether it lives in a fork.
fn head_of(value: &Value) -> anyhow::Result<PullHead> {
    let sha = value["head"]["sha"]
        .as_str()
        .context("a PR without head.sha")?;
    let branch = value["head"]["ref"]
        .as_str()
        .context("a PR without head.ref")?;
    Ok(PullHead {
        sha: sha.into(),
        branch: branch.into(),
        fork: !same_repository(&value["head"]["repo"], &value["base"]["repo"]),
    })
}

/// Whether a PR's head repository is its base repository: the same id, or
/// without ids the same full name in any case; a null head repository (a
/// deleted fork) is not.
fn same_repository(head: &Value, base: &Value) -> bool {
    if head.is_null() || base.is_null() {
        return false;
    }
    match (head["id"].as_u64(), base["id"].as_u64()) {
        (Some(head), Some(base)) => head == base,
        _ => match (head["full_name"].as_str(), base["full_name"].as_str()) {
            (Some(head), Some(base)) => head.eq_ignore_ascii_case(base),
            _ => false,
        },
    }
}
