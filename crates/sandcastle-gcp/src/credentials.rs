//! The credentials of every Google API call (PRD §8 `Identity`, §13).
//!
//! An OAuth access token, from `GOOGLE_OAUTH_ACCESS_TOKEN` when it is set (the
//! stand's host, `gcloud auth print-access-token`), else from the
//! `authorized_user` ADC file `GOOGLE_APPLICATION_CREDENTIALS` names (a
//! refresh token, the form `gcloud` keeps per account: the contract tests),
//! else from the metadata server of the identity the process runs as (Cloud
//! Run's).

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, bail};
use sandcastle_core::clock::Clock;
use serde::Deserialize;

/// The variable of a fixed access token.
pub const TOKEN_VAR: &str = "GOOGLE_OAUTH_ACCESS_TOKEN";

/// The variable naming an ADC file, as Google's client libraries read it.
pub const ADC_VAR: &str = "GOOGLE_APPLICATION_CREDENTIALS";

/// Google's OAuth token endpoint, where a refresh token is exchanged.
pub const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

/// The metadata server's host, unless `GCE_METADATA_HOST` names another
/// (Google's client libraries read the same variable).
const METADATA_HOST: &str = "metadata.google.internal";

/// The path of the default identity's token on the metadata server.
pub const TOKEN_PATH: &str = "/computeMetadata/v1/instance/service-accounts/default/token";

/// A token is fetched again this long before it expires.
const MARGIN: Duration = Duration::from_mins(1);

pub struct Credentials {
    source: Source,
    http: reqwest::Client,
    /// The process's, which also limits the calls made with these.
    pub(crate) clock: Arc<dyn Clock>,
    /// The metadata server's last token and when it expires.
    cached: Mutex<Option<(String, Duration)>>,
}

enum Source {
    Fixed(String),
    /// The metadata server's base URL.
    Metadata(String),
    /// An `authorized_user` ADC file's refresh token, exchanged at a token
    /// endpoint (the URL).
    User(AuthorizedUser, String),
}

/// An ADC file of `"type": "authorized_user"`, the fields read of it.
#[derive(Deserialize)]
struct AuthorizedUser {
    client_id: String,
    client_secret: String,
    refresh_token: String,
}

#[derive(Deserialize)]
struct Adc {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct Token {
    access_token: String,
    expires_in: u64,
}

impl Credentials {
    /// `GOOGLE_OAUTH_ACCESS_TOKEN` when it is set and not empty, else the
    /// ADC file of `GOOGLE_APPLICATION_CREDENTIALS` when that is set and not
    /// empty, else the metadata server (of `GCE_METADATA_HOST`, else
    /// Google's).
    ///
    /// # Errors
    ///
    /// When the ADC file cannot be read or is no `authorized_user`'s.
    pub fn from_env(clock: Arc<dyn Clock>) -> anyhow::Result<Self> {
        let set = |var| std::env::var(var).ok().filter(|v: &String| !v.is_empty());
        if let Some(token) = set(TOKEN_VAR) {
            return Ok(Self::new(Source::Fixed(token), clock));
        }
        if let Some(file) = set(ADC_VAR) {
            return Self::authorized_user(Path::new(&file), TOKEN_URL, clock);
        }
        let host = std::env::var("GCE_METADATA_HOST");
        let host = host.as_deref().unwrap_or(METADATA_HOST);
        Ok(Self::metadata(&format!("http://{host}"), clock))
    }

    /// The tokens the refresh token of the `authorized_user` ADC file `file`
    /// gets at the token endpoint `token_url`.
    ///
    /// # Errors
    ///
    /// When `file` cannot be read, or holds no `authorized_user`'s refresh
    /// token (a service account's key, an external account: not taken).
    pub fn authorized_user(
        file: &Path,
        token_url: &str,
        clock: Arc<dyn Clock>,
    ) -> anyhow::Result<Self> {
        let text = std::fs::read(file)
            .with_context(|| format!("reading the ADC file {}", file.display()))?;
        let adc: Adc = serde_json::from_slice(&text).with_context(|| {
            format!(
                "the ADC file {} is no JSON object with a type",
                file.display()
            )
        })?;
        if adc.kind != "authorized_user" {
            bail!(
                "the ADC file {} is of type {:?}: only \"authorized_user\" is taken",
                file.display(),
                adc.kind
            );
        }
        let user: AuthorizedUser = serde_json::from_slice(&text)
            .with_context(|| format!("the authorized_user ADC file {}", file.display()))?;
        Ok(Self::new(Source::User(user, token_url.into()), clock))
    }

    /// The tokens of the metadata server at `base`.
    #[must_use]
    pub fn metadata(base: &str, clock: Arc<dyn Clock>) -> Self {
        Self::new(Source::Metadata(base.trim_end_matches('/').into()), clock)
    }

    /// Always `token`.
    #[must_use]
    pub fn fixed(token: &str, clock: Arc<dyn Clock>) -> Self {
        Self::new(Source::Fixed(token.into()), clock)
    }

    fn new(source: Source, clock: Arc<dyn Clock>) -> Self {
        Self {
            source,
            http: reqwest::Client::new(),
            clock,
            cached: Mutex::default(),
        }
    }

    /// An access token valid for at least a minute more, fetched from the
    /// metadata server (or the token endpoint) only when the last one is
    /// that close to its end.
    ///
    /// # Errors
    ///
    /// When the metadata server (or the token endpoint) does not answer a
    /// token.
    ///
    /// # Panics
    ///
    /// When the lock on the cached token is poisoned.
    pub async fn token(&self) -> anyhow::Result<String> {
        if let Source::Fixed(token) = &self.source {
            return Ok(token.clone());
        }
        let now = self.clock.now();
        if let Some((token, end)) = &*self.cached.lock().unwrap()
            && now + MARGIN < *end
        {
            return Ok(token.clone());
        }
        let (request, url) = match &self.source {
            Source::Fixed(_) => unreachable!("answered above"),
            Source::Metadata(base) => {
                let url = format!("{base}{TOKEN_PATH}");
                (self.http.get(&url).header("Metadata-Flavor", "Google"), url)
            }
            Source::User(user, url) => {
                let form = [
                    ("grant_type", "refresh_token"),
                    ("client_id", &user.client_id),
                    ("client_secret", &user.client_secret),
                    ("refresh_token", &user.refresh_token),
                ];
                let body = url::form_urlencoded::Serializer::new(String::new())
                    .extend_pairs(form)
                    .finish();
                let request = self.http.post(url).body(body);
                let request = request.header("Content-Type", "application/x-www-form-urlencoded");
                (request, url.clone())
            }
        };
        let answer = (request.send().await)
            .and_then(reqwest::Response::error_for_status)
            .with_context(|| format!("an access token from {url}"))?;
        let body = answer.bytes().await?;
        // No cause: the parser's error may quote the answer, a credential.
        let token = serde_json::from_slice::<Token>(&body).ok();
        let token = token.with_context(|| format!("{url} answered no token that can be read"))?;
        let end = now + Duration::from_secs(token.expires_in);
        *self.cached.lock().unwrap() = Some((token.access_token.clone(), end));
        Ok(token.access_token)
    }
}
