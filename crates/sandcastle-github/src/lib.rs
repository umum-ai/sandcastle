//! The GitHub client: the repository contents sandcastle reads over the REST
//! API (default branch, ref → SHA, the tree at a SHA), the account a
//! caller's GitHub token names, the GitHub App's user authorization (the
//! upstream leg of the browser flow), and the bot's calls ([`Bot`]: an
//! issue's comments, a new comment, a collaborator's permission).
//!
//! With the App's key ([`HttpGitHub::with_app_key`]) every request under
//! `/repos/{owner}/{repo}/` carries an installation token of that
//! repository, found and minted as the App ([`installations`]), asking only
//! for the permissions of its use: the reads one, the bot's comments and
//! issue another, the commit statuses a third, the commits it creates the
//! write token; without it they go
//! without a token. `user` sends the caller's token, and
//! `exchange_code` the App's client secret. With the App's key it also
//! reads and redelivers the App's webhook delivery log as the App
//! ([`sandcastle_core::providers::HookDeliveries`]), and mints the tokens
//! an execution reads its repositories with ([`RepoTokens`]).
//!
//! An execution that may not act as the App holds one such token
//! ([`HttpGitHub::with_token`]): it sends it for the repositories it was
//! minted for and refuses, before sending anything, every other one; once
//! GitHub answers it 401 or 403, it says so ([`refused`](sandcastle_core::providers::GitHub::refused)).

pub mod actions;
mod comments;
mod documents;
mod drift;
mod hooks;
pub mod installations;
mod merges;
mod provider;
mod refs;

use std::{
    path::{Component, Path},
    sync::Arc,
};

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::StatusCode;
use sandcastle_core::{
    again,
    answer::{Answer, whole},
    clock::Clock,
    providers::RepoTokens,
};

pub use comments::Bot;
pub use documents::HttpDocuments;
use installations::{Grant, Installations};

/// The REST API version whose request and error contract the writes rely on,
/// sent as `X-GitHub-Api-Version`.
pub const API_VERSION: &str = "2022-11-28";

pub struct HttpGitHub {
    base: String,
    // Follows redirects by default: the tarball answers with one.
    client: reqwest::Client,
    app: Option<App>,
    installations: Option<Installations>,
    scope: Option<Scope>,
}

/// The one token of an execution and the repositories it was minted for.
struct Scope {
    token: Option<String>,
    repos: Vec<String>,
    /// GitHub answered a request with it 401 or 403.
    refused: std::sync::atomic::AtomicBool,
}

impl Scope {
    /// The token, when it covers `repo`: else nothing is sent.
    fn token_for(&self, repo: &str) -> anyhow::Result<&str> {
        let token = self.token.as_deref().filter(|_| self.covers(repo));
        token.with_context(|| format!("this execution has no GitHub token for {repo}"))
    }

    /// Remembers a 401 or 403 to the token.
    fn judge(&self, status: StatusCode) {
        if [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN].contains(&status) {
            self.refused
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Whether this token reads `repo` (`owner/name`, any case).
    fn covers(&self, repo: &str) -> bool {
        self.token.is_some() && self.repos.iter().any(|r| r.eq_ignore_ascii_case(repo))
    }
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
            scope: None,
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

    /// The same, reading GitHub with `token` alone, minted for `repos`
    /// (`owner/name`): it never acts as the App (no JWT, no installation
    /// token, no client secret), and refuses a request for any other
    /// repository, or for every one when `token` is `None`, before sending.
    #[must_use]
    pub fn with_token(self, token: Option<String>, repos: Vec<String>) -> Self {
        Self {
            app: None,
            installations: None,
            scope: Some(Scope {
                token,
                repos,
                refused: false.into(),
            }),
            ..self
        }
    }

    fn app(&self) -> anyhow::Result<&App> {
        self.app
            .as_ref()
            .context("no GitHub App is configured (github.client_id and its client secret)")
    }

    /// Sends the request `build` makes for `repo`. With an execution's token,
    /// that token when it covers `repo`, else nothing is sent; a 401 or 403
    /// to it is remembered ([`refused`](sandcastle_core::providers::GitHub::refused)). With the App's
    /// key, the installation token of `repo` for the use `grant`; a 401 to
    /// it drops that token, and the request is sent once more with a new one
    /// (GitHub revoked it, or forgot it).
    async fn send(
        &self,
        repo: &str,
        grant: Grant<'_>,
        build: impl Fn() -> reqwest::RequestBuilder + Send,
    ) -> anyhow::Result<reqwest::Response> {
        if let Some(scope) = &self.scope {
            let token = scope.token_for(repo)?;
            let response = build().bearer_auth(token).send().await?;
            scope.judge(response.status());
            return Ok(response);
        }
        let Some(installations) = &self.installations else {
            return Ok(build().send().await?);
        };
        let token = installations.token(&self.client, &self.base, repo, grant);
        let token = token.await?;
        let response = build().bearer_auth(&token).send().await?;
        if response.status() != StatusCode::UNAUTHORIZED {
            return Ok(response);
        }
        installations.forget(&token);
        let token = installations.token(&self.client, &self.base, repo, grant);
        let token = token.await?;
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
        self.send(repo, Grant::Read, || {
            self.client
                .get(url.clone())
                .header("accept", "application/vnd.github+json")
                .header("user-agent", "sandcastle")
        })
        .await
        .with_context(|| format!("GET {url}"))
    }

    /// The whole answer of `GET /repos/{repo}/{rest...}`, a read a staging's
    /// run asks again while its fault may pass (`download`: its time counts
    /// from its first fault). Only the read is repeated: with the App's key
    /// its token is got before, and after a 401, as [`Self::send`] does.
    async fn asked(&self, repo: &str, rest: &[&str], download: bool) -> anyhow::Result<Answer> {
        let url = self.repo_url(repo, rest)?;
        let what = format!("GET {url}");
        let asked = async {
            if let Some(scope) = &self.scope {
                let token = scope.token_for(repo)?;
                let answer = self.ask(&url, &what, Some(token), download).await?;
                scope.judge(answer.status);
                return Ok(answer);
            }
            let Some(installations) = &self.installations else {
                return self.ask(&url, &what, None, download).await;
            };
            let token = || installations.token(&self.client, &self.base, repo, Grant::Read);
            let held = token().await?;
            let answer = self.ask(&url, &what, Some(&held), download).await?;
            if answer.status != StatusCode::UNAUTHORIZED {
                return Ok(answer);
            }
            installations.forget(&held);
            let anew = token().await?;
            self.ask(&url, &what, Some(&anew), download).await
        };
        asked.await
    }

    /// The answer of `url`, asked with `token`, again while its fault may
    /// pass.
    async fn ask(
        &self,
        url: &reqwest::Url,
        what: &str,
        token: Option<&str>,
        download: bool,
    ) -> anyhow::Result<Answer> {
        let attempt = || {
            let request = self
                .client
                .get(url.clone())
                .header("accept", "application/vnd.github+json")
                .header("user-agent", "sandcastle");
            whole(match token {
                Some(token) => request.bearer_auth(token),
                None => request,
            })
        };
        if download {
            again::download(what, attempt).await
        } else {
            again::read(what, attempt).await
        }
    }
}

#[async_trait]
impl RepoTokens for HttpGitHub {
    async fn read_token(&self, repos: &[String]) -> anyhow::Result<String> {
        let installations = self.installations.as_ref();
        let installations = installations.context("no GitHub App key (github-app-key)")?;
        installations.scoped(&self.client, &self.base, repos).await
    }

    async fn installation(&self, repo: &str) -> anyhow::Result<u64> {
        let installations = self.installations.as_ref();
        let installations = installations.context("no GitHub App key (github-app-key)")?;
        installations
            .installation(&self.client, &self.base, repo)
            .await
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
