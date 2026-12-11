//! The GitHub App authenticating as itself.
//!
//! Its JWT, each repository's installation, found when a request first needs
//! that repository, and the installation tokens, minted with the JWT and
//! renewed before they expire, each asking only for the permissions of its
//! use ([`Grant`]); and the tokens scoped to some repositories for an
//! execution that may not act as the App, minted anew each time.
//!
//! Use the REST token endpoint directly so each request can restrict both
//! `repositories` and `permissions`. Repository selection alone would still
//! expose the App's wider grants within the selected repositories.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, bail};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::StatusCode;
use sandcastle_core::{again, answer, clock::Clock, watermark::second};
use serde_json::{Value, json};

use crate::API_VERSION;

/// How long before its `expires_at` an installation token is renewed: a
/// request that finds less left mints a new one first.
pub const RENEWAL_MARGIN: Duration = Duration::from_mins(5);

/// What a token the App mints is for, and so the permissions it asks: the
/// App's own grant is wider than any one use, and widens none of them.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Grant<'a> {
    /// The reads: contents, issues and pull requests, read.
    Read,
    /// The bot's comments, and the issue it opens, edits and pins: `issues:
    /// write` (GitHub takes it for a PR's comments too).
    Reply,
    /// The statuses of a commit, created and read: `statuses: write` alone.
    Status,
    /// The write token: `contents: write` alone, limited to those of these
    /// repositories (`owner/name`) on the installation of the request's.
    Write(&'a [String]),
}

impl Grant<'_> {
    /// The permissions a token of this use asks, as GitHub names them.
    const fn permissions(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Read => &[
                ("contents", "read"),
                ("issues", "read"),
                ("pull_requests", "read"),
            ],
            Self::Reply => &[("issues", "write")],
            Self::Status => &[("statuses", "write")],
            Self::Write(_) => &[("contents", "write")],
        }
    }

    /// The use after this one, from [`Grant::Read`] through every use: a use
    /// added has its place here, and so in [`app_permissions`].
    const fn next(self) -> Option<Self> {
        match self {
            Self::Read => Some(Self::Reply),
            Self::Reply => Some(Self::Status),
            Self::Status => Some(Self::Write(&[])),
            Self::Write(_) => None,
        }
    }
}

/// The permissions the App itself is created with: each one a token of some
/// use asks, at the highest level asked.
#[must_use]
pub fn app_permissions() -> BTreeMap<&'static str, &'static str> {
    let mut all = BTreeMap::new();
    for grant in std::iter::successors(Some(Grant::Read), |grant| grant.next()) {
        for (name, level) in grant.permissions() {
            let held = all.entry(*name).or_insert(*level);
            if *level == "write" {
                *held = level;
            }
        }
    }
    all
}

/// The App's id and key, and what they found and minted, in memory.
pub(crate) struct Installations {
    app_id: String,
    key: EncodingKey,
    clock: Arc<dyn Clock>,
    /// Each repository's installation id, by its lowercase `owner/repo`.
    found: Mutex<HashMap<String, u64>>,
    /// The tokens held, by installation and the body they were minted with
    /// (what they may do), each with its `expires_at`.
    tokens: Mutex<HashMap<(u64, String), (String, Duration)>>,
}

impl Installations {
    pub(crate) fn new(app_id: &str, key_pem: &str, clock: Arc<dyn Clock>) -> anyhow::Result<Self> {
        let key = EncodingKey::from_rsa_pem(key_pem.as_bytes())
            .map_err(|e| anyhow::anyhow!("the GitHub App's key is no RSA key in PEM: {e}"))?;
        Ok(Self {
            app_id: app_id.into(),
            key,
            clock,
            found: Mutex::default(),
            tokens: Mutex::default(),
        })
    }

    /// The App's JWT: RS256, `iss` the App's id, issued a minute ago (for
    /// clock drift) and expiring in nine minutes (GitHub takes ten at most).
    fn jwt(&self) -> anyhow::Result<String> {
        let now = self.clock.now().as_secs();
        let claims = json!({"iat": now.saturating_sub(60), "exp": now + 540, "iss": self.app_id});
        jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &self.key)
            .map_err(|e| anyhow::anyhow!("signing the GitHub App's JWT: {e}"))
    }

    /// The installation token for `repo` of the use `grant`: the one held
    /// for that installation and grant while more than [`RENEWAL_MARGIN`] is
    /// left of it on the clock, else a new one. A token of one grant never
    /// serves another.
    pub(crate) async fn token(
        &self,
        client: &reqwest::Client,
        base: &str,
        repo: &str,
        grant: Grant<'_>,
    ) -> anyhow::Result<String> {
        let id = self.installation(client, base, repo).await?;
        let permissions: BTreeMap<_, _> = grant.permissions().iter().copied().collect();
        let mut body = json!({"permissions": permissions});
        if let Grant::Write(repos) = grant {
            let mut names = Vec::new();
            for other in repos {
                if self.installation(client, base, other).await? == id {
                    names.push(other.split_once('/').map_or(other.as_str(), |(_, n)| n));
                }
            }
            names.sort_unstable();
            names.dedup();
            body["repositories"] = json!(names);
        }
        let key = (id, body.to_string());
        let now = self.clock.now();
        let held = self.tokens.lock().unwrap().get(&key).cloned();
        if let Some((token, expires_at)) = held
            && now + RENEWAL_MARGIN < expires_at
        {
            return Ok(token);
        }
        let (token, expires_at) = self.mint(client, base, id, Some(&body)).await?;
        let minted = (token.clone(), expires_at);
        self.tokens.lock().unwrap().insert(key, minted);
        Ok(token)
    }

    /// Drops `token`, which GitHub refused: the next request mints anew.
    pub(crate) fn forget(&self, token: &str) {
        self.tokens.lock().unwrap().retain(|_, (t, _)| t != token);
    }

    /// `repo`'s installation id, looked up once with the JWT (`GET
    /// /repos/{owner}/{repo}/installation`).
    pub(crate) async fn installation(
        &self,
        client: &reqwest::Client,
        base: &str,
        repo: &str,
    ) -> anyhow::Result<u64> {
        let name = repo.to_ascii_lowercase();
        if let Some(id) = self.found.lock().unwrap().get(&name) {
            return Ok(*id);
        }
        let mut url = reqwest::Url::parse(base)?;
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("{base} cannot be a base"))?
            .pop_if_empty()
            .push("repos")
            .extend(repo.splitn(2, '/'))
            .push("installation");
        // its own read, apart from the mint that may follow it
        let what = format!("GET {url}");
        let attempt = || async { answer::whole(self.as_app(client.get(url.clone()))?).await };
        let read = async {
            let answer = again::read(&what, attempt).await?;
            judged(answer.status, &answer.body, &what)
        };
        let value = read
            .await
            .map_err(|e| e.context(format!("finding the GitHub App's installation on {repo}")))?;
        let id = value["id"]
            .as_u64()
            .with_context(|| format!("GET {url}: an installation without id"))?;
        self.found.lock().unwrap().insert(name, id);
        Ok(id)
    }

    /// A token that reads the contents of `repos` (`owner/name`) and
    /// nothing else: their installation's token restricted by `repositories`
    /// and `permissions: {contents: read}`. Never cached: each execution gets
    /// its own.
    ///
    /// shortcut: the repositories must share one installation (one account);
    /// mint one token per installation once a config spans owners.
    pub(crate) async fn scoped(
        &self,
        client: &reqwest::Client,
        base: &str,
        repos: &[String],
    ) -> anyhow::Result<String> {
        let mut ids = Vec::new();
        for repo in repos {
            ids.push(self.installation(client, base, repo).await?);
        }
        ids.sort_unstable();
        ids.dedup();
        let [id] = ids[..] else {
            bail!(
                "no one installation of the GitHub App holds every one of [{}]",
                repos.join(", ")
            );
        };
        let names: Vec<&str> = repos
            .iter()
            .map(|r| r.split_once('/').map_or(r.as_str(), |(_, name)| name))
            .collect();
        let body = json!({"repositories": names, "permissions": {"contents": "read"}});
        Ok(self.mint(client, base, id, Some(&body)).await?.0)
    }

    /// A new token of the installation `id` and its `expires_at` (`POST
    /// /app/installations/{id}/access_tokens`), restricted by `body` if any.
    async fn mint(
        &self,
        client: &reqwest::Client,
        base: &str,
        id: u64,
        body: Option<&Value>,
    ) -> anyhow::Result<(String, Duration)> {
        let url = reqwest::Url::parse(&format!("{base}/app/installations/{id}/access_tokens"))?;
        // an empty body still says its length: Cloud Run's front end answers 411 to a POST without
        let body = body.map(Value::to_string).unwrap_or_default();
        let request = client
            .post(url.clone())
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::CONTENT_LENGTH, body.len())
            .body(body);
        let value = self.call(request, &format!("POST {url}")).await?;
        let token = value["token"].as_str().filter(|t| !t.is_empty());
        let token = token.with_context(|| format!("POST {url}: an answer without token"))?;
        let expires_at = value["expires_at"]
            .as_str()
            .and_then(second)
            .map(Duration::from_secs);
        let expires_at =
            expires_at.with_context(|| format!("POST {url}: an answer without expires_at"))?;
        Ok((token.into(), expires_at))
    }

    /// `request` as the App: its JWT and GitHub's API headers.
    pub(crate) fn as_app(
        &self,
        request: reqwest::RequestBuilder,
    ) -> anyhow::Result<reqwest::RequestBuilder> {
        Ok(request
            .bearer_auth(self.jwt()?)
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", API_VERSION)
            .header("user-agent", "sandcastle"))
    }

    /// Sends `request` with the JWT and reads its JSON. The errors name the
    /// URL and the status, never the JWT.
    async fn call(&self, request: reqwest::RequestBuilder, what: &str) -> anyhow::Result<Value> {
        let response = self
            .as_app(request)?
            .send()
            .await
            .with_context(|| what.to_owned())?;
        let status = response.status();
        judged(status, &response.bytes().await?, what)
    }
}

/// The JSON of the answer `body` to `what`, when `status` is a success.
fn judged(status: StatusCode, body: &[u8], what: &str) -> anyhow::Result<Value> {
    match status {
        status if status.is_success() => Ok(serde_json::from_slice(body)?),
        StatusCode::NOT_FOUND => bail!("{what}: 404: the GitHub App is not installed there"),
        status => bail!("{what}: {status}"),
    }
}
