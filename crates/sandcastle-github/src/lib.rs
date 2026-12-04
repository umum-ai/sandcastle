//! Everything GitHub. The client speaks the GitHub REST API at a configurable
//! base URL; locally and in tests that URL is the fake server of [`fake`].

pub mod fake;

use std::path::Path;

use anyhow::{Context, Result, bail};
use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use serde_json::Value;

pub struct GitHub {
    base: String,
    http: Client,
}

impl GitHub {
    pub fn new(base: &str) -> GitHub {
        GitHub {
            base: base.trim_end_matches('/').into(),
            http: Client::new(),
        }
    }

    fn get(&self, path: &str) -> Result<Response> {
        let url = format!("{}{path}", self.base);
        self.http
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("User-Agent", "sandcastle")
            .send()
            .with_context(|| format!("GET {url}"))
    }

    fn json(&self, path: &str, what: &str) -> Result<Value> {
        let response = self.get(path)?;
        match response.status() {
            StatusCode::OK => Ok(response.json()?),
            StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY => bail!("{what} not found"),
            status => bail!("GitHub answered {status} for {what}"),
        }
    }

    pub fn default_branch(&self, repo: &str) -> Result<String> {
        let body = self.json(&format!("/repos/{repo}"), &format!("repository {repo}"))?;
        body["default_branch"]
            .as_str()
            .map(String::from)
            .context("repository without default_branch")
    }

    /// Resolves a branch or a commit SHA to the commit SHA.
    pub fn resolve(&self, repo: &str, git_ref: &str) -> Result<String> {
        let body = self.json(
            &format!("/repos/{repo}/commits/{git_ref}"),
            &format!("ref {git_ref} of {repo}"),
        )?;
        body["sha"]
            .as_str()
            .map(String::from)
            .context("commit without sha")
    }

    /// The SHA of a commit's root tree (`commit.tree.sha`), without its contents.
    pub fn tree(&self, repo: &str, sha: &str) -> Result<String> {
        let body = self.json(
            &format!("/repos/{repo}/commits/{sha}"),
            &format!("commit {sha} of {repo}"),
        )?;
        body["commit"]["tree"]["sha"]
            .as_str()
            .map(String::from)
            .context("commit without commit.tree.sha")
    }

    /// Unpacks the commit's tree into `dest`, which must not exist yet
    /// (GitHub's tarball holds one top directory; it becomes `dest`).
    pub fn fetch(&self, repo: &str, sha: &str, dest: &Path) -> Result<()> {
        let response = self.get(&format!("/repos/{repo}/tarball/{sha}"))?;
        if !response.status().is_success() {
            bail!(
                "GitHub answered {} for the tarball of {repo}@{sha}",
                response.status()
            );
        }
        let unpack = dest.with_extension("unpack");
        if unpack.exists() {
            std::fs::remove_dir_all(&unpack)?;
        }
        // `unpack` refuses entries escaping the directory. Files get the time
        // of this checkout, not the commit's: buildx re-sends a context file
        // only when its size or mtime changed, and its context cache is shared
        // between context paths that differ only in upper directories (one
        // staging name in two stands), so two commits' same-size files of one
        // commit time would build the stale one.
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(response));
        archive.set_preserve_mtime(false);
        archive.unpack(&unpack)?;
        let mut top = std::fs::read_dir(&unpack)?;
        let (Some(dir), None) = (top.next(), top.next()) else {
            bail!("the tarball of {repo}@{sha} does not hold exactly one directory");
        };
        std::fs::rename(dir?.path(), dest)?;
        std::fs::remove_dir(&unpack)?;
        Ok(())
    }
}
