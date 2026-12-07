//! The GitHub client: the repository contents sandcastle reads over the REST
//! API (default branch, ref → SHA, the tree at a SHA), the account a
//! caller's GitHub token names, the GitHub App's user authorization (the
//! upstream leg of the browser flow), and the bot's calls ([`Bot`]: an
//! issue's comments, a new comment, a collaborator's permission).
//!
//! With the App's key ([`HttpGitHub::with_app_key`]) every request under
//! `/repos/{owner}/{repo}/` carries the installation token of that
//! repository, found and minted as the App ([`installations`]); without
//! it they go without a token. `user` sends the caller's token, and
//! `exchange_code` the App's client secret. With the App's key it also
//! reads and redelivers the App's webhook delivery log as the App
//! ([`sandcastle_core::providers::HookDeliveries`]).

mod comments;
mod documents;
mod hooks;
pub mod installations;
mod provider;

use std::{
    path::{Component, Path},
    sync::Arc,
};

use anyhow::{Context, bail};
use reqwest::StatusCode;
use sandcastle_core::clock::Clock;

pub use comments::Bot;
pub use documents::HttpDocuments;
use installations::Installations;

/// The REST API version whose request and error contract the writes rely on,
/// sent as `X-GitHub-Api-Version`.
pub const API_VERSION: &str = "2022-11-28";

pub struct HttpGitHub {
    base: String,
    // Follows redirects by default: the tarball answers with one.
    client: reqwest::Client,
    app: Option<App>,
    installations: Option<Installations>,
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
            installations: None,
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

    /// The same, authenticated as the GitHub App `app_id` by its private key
    /// `key_pem` (PEM, PKCS#8 or PKCS#1): each request for a repository
    /// carries that repository's installation token, its times read from
    /// `clock`.
    ///
    /// # Errors
    ///
    /// When the key is no RSA private key in PEM.
    pub fn with_app_key(
        self,
        app_id: &str,
        key_pem: &str,
        clock: Arc<dyn Clock>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            installations: Some(Installations::new(app_id, key_pem, clock)?),
            ..self
        })
    }

    fn app(&self) -> anyhow::Result<&App> {
        self.app
            .as_ref()
            .context("no GitHub App is configured (github.client_id and its client secret)")
    }

    /// Sends the request `build` makes for `repo`. With the App's key, with
    /// the installation token of `repo`; a 401 to it drops that token, and
    /// the request is sent once more with a new one (GitHub revoked it, or
    /// forgot it).
    async fn send(
        &self,
        repo: &str,
        build: impl Fn() -> reqwest::RequestBuilder + Send,
    ) -> anyhow::Result<reqwest::Response> {
        let Some(installations) = &self.installations else {
            return Ok(build().send().await?);
        };
        let token = installations.token(&self.client, &self.base, repo).await?;
        let response = build().bearer_auth(&token).send().await?;
        if response.status() != StatusCode::UNAUTHORIZED {
            return Ok(response);
        }
        installations.forget(&token);
        let token = installations.token(&self.client, &self.base, repo).await?;
        Ok(build().bearer_auth(&token).send().await?)
    }

    /// `/repos/{repo}/{rest...}`, each part one percent-encoded path segment:
    /// a ref like `main?x` or `../x` must not be read as anything else.
    fn repo_url(&self, repo: &str, rest: &[&str]) -> anyhow::Result<reqwest::Url> {
        let mut url = reqwest::Url::parse(&self.base)?;
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("{} cannot be a base", self.base))?
            .pop_if_empty()
            .push("repos")
            .extend(repo.splitn(2, '/'))
            .extend(rest);
        Ok(url)
    }

    /// GETs `/repos/{repo}/{rest...}` (see [`Self::repo_url`]).
    async fn get(&self, repo: &str, rest: &[&str]) -> anyhow::Result<reqwest::Response> {
        let url = self.repo_url(repo, rest)?;
        self.send(repo, || {
            self.client
                .get(url.clone())
                .header("accept", "application/vnd.github+json")
                .header("user-agent", "sandcastle")
        })
        .await
        .with_context(|| format!("GET {url}"))
    }

    async fn json(&self, repo: &str) -> anyhow::Result<serde_json::Value> {
        let response = self.get(repo, &[]).await?;
        let status = response.status();
        let body = response.bytes().await?;
        if !status.is_success() {
            bail!("GET {repo}: {status} {}", String::from_utf8_lossy(&body));
        }
        Ok(serde_json::from_slice(&body)?)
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
