//! The GitHub client: the repository contents sandcastle reads over the REST
//! API (default branch, ref → SHA, the tree at a SHA). This milestone talks
//! to the fake GitHub of the local stack, over plain HTTP and without a token.

use std::path::{Component, Path};

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::StatusCode;
use sandcastle_core::providers::GitHub;
use serde_json::Value;

pub struct HttpGitHub {
    base: String,
    // Follows redirects by default: the tarball answers with one.
    client: reqwest::Client,
}

impl HttpGitHub {
    pub fn new(base: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').into(),
            client: reqwest::Client::new(),
        }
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

#[async_trait]
impl GitHub for HttpGitHub {
    async fn default_branch(&self, repo: &str) -> anyhow::Result<String> {
        let value = self.json(repo).await?;
        value["default_branch"]
            .as_str()
            .map(str::to_owned)
            .with_context(|| format!("{repo} has no default_branch"))
    }

    async fn resolve(&self, repo: &str, reference: &str) -> anyhow::Result<Option<String>> {
        // `commits/{ref}` takes a branch or a SHA; GitHub answers 422 for a ref
        // that names no commit, and 404 for one it cannot find.
        let path = format!("{repo} commits/{reference}");
        let response = self.get(repo, &["commits", reference]).await?;
        match response.status() {
            StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY => Ok(None),
            status if status.is_success() => {
                let value: Value = serde_json::from_slice(&response.bytes().await?)?;
                let sha = value["sha"].as_str().context("a commit without sha")?;
                Ok(Some(sha.into()))
            }
            status => bail!("GET {path}: {status}"),
        }
    }

    async fn fetch(&self, repo: &str, sha: &str, dest: &Path) -> anyhow::Result<()> {
        let path = format!("{repo} tarball/{sha}");
        let response = self.get(repo, &["tarball", sha]).await?;
        let status = response.status();
        if !status.is_success() {
            bail!("GET {path}: {status}");
        }
        let bytes = response.bytes().await?;
        unpack(&bytes, dest).with_context(|| format!("unpacking {repo}@{sha}"))
    }
}

/// Unpacks a GitHub tarball into `dest`, without its top directory
/// (`{owner}-{repo}-{sha7}/`). An entry that would land outside is refused.
fn unpack(tar_gz: &[u8], dest: &Path) -> anyhow::Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tar_gz));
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
