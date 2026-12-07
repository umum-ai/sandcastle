//! The GitHub client: the repository contents sandcastle reads over the REST
//! API (default branch, ref → SHA, the tree at a SHA), and the account a
//! caller's GitHub token names, and the GitHub App's user authorization (the
//! upstream leg of the browser flow). This milestone talks to the fake GitHub
//! of the local stack, over plain HTTP; only `user` and the bot's calls
//! ([`Bot`]: an issue's comments, a new comment, a collaborator's
//! permission, with the installation's token) send a token, and only
//! `exchange_code` the App's client secret.

mod documents;
mod provider;

use std::path::{Component, Path};

use anyhow::{Context, bail};
use async_trait::async_trait;
use sandcastle_core::providers::{IssueComment, IssueComments, Refused};
use serde_json::Value;

pub use documents::HttpDocuments;

/// The REST API version whose request and error contract the writes rely on,
/// sent as `X-GitHub-Api-Version`.
pub const API_VERSION: &str = "2022-11-28";

pub struct HttpGitHub {
    base: String,
    // Follows redirects by default: the tarball answers with one.
    client: reqwest::Client,
    app: Option<App>,
}

/// The GitHub App of the user authorization: GitHub's web base, its client
/// id and its client secret.
struct App {
    web: String,
    client_id: String,
    secret: String,
}

impl HttpGitHub {
    #[must_use]
    pub fn new(base: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').into(),
            client: reqwest::Client::new(),
            app: None,
        }
    }

    /// The same, with the GitHub App whose user authorization lives under
    /// GitHub's web base `web` (`https://github.com`).
    #[must_use]
    pub fn with_app(self, web: &str, client_id: &str, secret: &str) -> Self {
        let app = App {
            web: web.trim_end_matches('/').into(),
            client_id: client_id.into(),
            secret: secret.into(),
        };
        Self {
            app: Some(app),
            ..self
        }
    }

    fn app(&self) -> anyhow::Result<&App> {
        self.app
            .as_ref()
            .context("no GitHub App is configured (github.client_id and its client secret)")
    }

    /// GETs `/repos/{repo}/{rest...}`, each part one percent-encoded path
    /// segment: a ref like `main?x` or `../x` must not be read as anything else.
    async fn get(&self, repo: &str, rest: &[&str]) -> anyhow::Result<reqwest::Response> {
        let mut url = reqwest::Url::parse(&self.base)?;
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("{} cannot be a base", self.base))?
            .pop_if_empty()
            .push("repos")
            .extend(repo.splitn(2, '/'))
            .extend(rest);
        self.client
            .get(url.clone())
            .header("accept", "application/vnd.github+json")
            .header("user-agent", "sandcastle")
            .send()
            .await
            .with_context(|| format!("GET {url}"))
    }

    async fn json(&self, repo: &str) -> anyhow::Result<Value> {
        let response = self.get(repo, &[]).await?;
        let status = response.status();
        let body = response.bytes().await?;
        if !status.is_success() {
            bail!("GET {repo}: {status} {}", String::from_utf8_lossy(&body));
        }
        Ok(serde_json::from_slice(&body)?)
    }
}

impl HttpGitHub {
    /// Posts the issue comment `body` on `repo`'s issue `number` with
    /// `token` (the bot's, for replies); returns the new comment's id.
    ///
    /// # Errors
    ///
    /// When the request fails or GitHub refuses it ([`Refused`]: GitHub
    /// answered an error status). The errors name the URL and the status,
    /// never the token.
    pub async fn comment(
        &self,
        token: &str,
        repo: &str,
        number: u64,
        body: &str,
    ) -> anyhow::Result<u64> {
        let url = format!("{}/repos/{repo}/issues/{number}/comments", self.base);
        let response = self
            .client
            .post(&url)
            .bearer_auth(token)
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", API_VERSION)
            .header("user-agent", "sandcastle")
            .header("content-type", "application/json")
            .body(serde_json::json!({ "body": body }).to_string())
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(Refused(format!("POST {url}: {status}")).into());
        }
        let value: Value = serde_json::from_slice(&response.bytes().await?)?;
        value["id"].as_u64().context("a comment without id")
    }
}

impl HttpGitHub {
    /// Replaces the body of `repo`'s issue comment `id` with `body`, with
    /// `token` (the bot's, which may edit only its own comments).
    ///
    /// # Errors
    ///
    /// When the request fails or GitHub refuses it. The errors name the URL
    /// and the status, never the token.
    pub async fn edit_comment(
        &self,
        token: &str,
        repo: &str,
        id: u64,
        body: &str,
    ) -> anyhow::Result<()> {
        let url = format!("{}/repos/{repo}/issues/comments/{id}", self.base);
        let response = self
            .client
            .patch(&url)
            .bearer_auth(token)
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", API_VERSION)
            .header("user-agent", "sandcastle")
            .header("content-type", "application/json")
            .body(serde_json::json!({ "body": body }).to_string())
            .send()
            .await
            .with_context(|| format!("PATCH {url}"))?;
        let status = response.status();
        if !status.is_success() {
            bail!("PATCH {url}: {status}");
        }
        Ok(())
    }
}

impl HttpGitHub {
    /// `login`'s collaborator permission on `repo` (`admin`, `write`,
    /// `read` or `none`), read with `token`.
    ///
    /// # Errors
    ///
    /// When the read fails or its answer holds no permission.
    pub async fn permission(&self, token: &str, repo: &str, login: &str) -> anyhow::Result<String> {
        let value = self
            .read(token, repo, &["collaborators", login, "permission"], &[])
            .await?;
        let permission = value["permission"].as_str();
        permission
            .map(str::to_owned)
            .context("a permission without permission")
    }

    /// Every comment of `repo`'s issue `number`, oldest first, read with
    /// `token` a page of 100 at a time.
    ///
    /// # Errors
    ///
    /// When a page cannot be read.
    pub async fn comments(
        &self,
        token: &str,
        repo: &str,
        number: u64,
    ) -> anyhow::Result<Vec<IssueComment>> {
        let mut all = Vec::new();
        for page in 1.. {
            let number = number.to_string();
            let page = page.to_string();
            let query = [("per_page", "100"), ("page", page.as_str())];
            let value = self
                .read(token, repo, &["issues", &number, "comments"], &query)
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

    /// GETs `/repos/{repo}/{rest...}?{query}` as JSON with `token`. The
    /// errors name the URL and the status, never the token.
    async fn read(
        &self,
        token: &str,
        repo: &str,
        rest: &[&str],
        query: &[(&str, &str)],
    ) -> anyhow::Result<Value> {
        let mut url = reqwest::Url::parse(&self.base)?;
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("{} cannot be a base", self.base))?
            .pop_if_empty()
            .push("repos")
            .extend(repo.splitn(2, '/'))
            .extend(rest);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let response = self
            .client
            .get(url.clone())
            .bearer_auth(token)
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", API_VERSION)
            .header("user-agent", "sandcastle")
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = response.status();
        if !status.is_success() {
            bail!("GET {url}: {status}");
        }
        Ok(serde_json::from_slice(&response.bytes().await?)?)
    }
}

/// GitHub's issue comments as the GitHub App's bot: [`HttpGitHub`] with the
/// installation's token (`serve`'s).
pub struct Bot {
    pub github: HttpGitHub,
    pub token: String,
    /// The bot account's login (`<app-slug>[bot]`), the settings' `github.bot`.
    pub login: String,
}

#[async_trait]
impl IssueComments for Bot {
    fn login(&self) -> &str {
        &self.login
    }

    async fn permission(&self, repo: &str, login: &str) -> anyhow::Result<String> {
        self.github.permission(&self.token, repo, login).await
    }

    async fn comments(&self, repo: &str, number: u64) -> anyhow::Result<Vec<IssueComment>> {
        self.github.comments(&self.token, repo, number).await
    }

    async fn post(&self, repo: &str, number: u64, body: &str) -> anyhow::Result<u64> {
        self.github.comment(&self.token, repo, number, body).await
    }

    async fn edit(&self, repo: &str, id: u64, body: &str) -> anyhow::Result<()> {
        self.github.edit_comment(&self.token, repo, id, body).await
    }
}

/// Unpacks a GitHub tarball into `dest`, without its top directory
/// (`{owner}-{repo}-{sha7}/`). An entry that would land outside is refused.
fn unpack(tar_gz: &[u8], dest: &Path) -> anyhow::Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tar_gz));
    // Files get the time of the fetch, not the header's (a commit's time,
    // or none): BuildKit's incremental context sync skips a file whose size
    // and mtime match its cached copy, and would build an older content.
    // The mode, and so the exec bit, is still applied.
    archive.set_preserve_mtime(false);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let mut parts = path.components();
        parts.next(); // the top directory
        let inner = parts.as_path();
        if inner.as_os_str().is_empty() {
            continue;
        }
        if !inner
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            bail!("entry {} leaves the tree", path.display());
        }
        // shortcut: links are refused rather than checked to stay inside the
        // tree; allow them once a service repository needs one.
        let kind = entry.header().entry_type();
        if kind.is_symlink() || kind.is_hard_link() {
            bail!("entry {} is a link", path.display());
        }
        let target = dest.join(inner);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        entry.unpack(&target)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{io::Write, os::unix::fs::PermissionsExt, time::SystemTime};

    use super::unpack;

    #[test]
    fn a_file_unpacks_with_the_time_of_the_fetch_and_keeps_its_exec_bit() {
        let before = SystemTime::now() - std::time::Duration::from_secs(1);
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        header.set_mode(0o755);
        header.set_mtime(0);
        tar.append_data(&mut header, "o-r-1234567/run.sh", &b"hi\n"[..])
            .unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&tar.into_inner().unwrap()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        unpack(&gz.finish().unwrap(), dir.path()).unwrap();
        let meta = std::fs::metadata(dir.path().join("run.sh")).unwrap();
        assert!(meta.modified().unwrap() >= before, "{:?}", meta.modified());
        assert_eq!(meta.permissions().mode() & 0o111, 0o111);
    }
}
