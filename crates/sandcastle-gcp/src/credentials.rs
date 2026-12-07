//! The credentials of every Google API call (PRD §8 `Identity`, §13).
//!
//! An OAuth access token, from `GOOGLE_OAUTH_ACCESS_TOKEN` when it is set (the
//! stand's host, `gcloud auth print-access-token`), else from the metadata
//! server of the identity the process runs as (Cloud Run's).

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Context;
use sandcastle_core::clock::Clock;
use serde::Deserialize;

/// The variable of a fixed access token.
pub const TOKEN_VAR: &str = "GOOGLE_OAUTH_ACCESS_TOKEN";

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
    clock: Arc<dyn Clock>,
    /// The metadata server's last token and when it expires.
    cached: Mutex<Option<(String, Duration)>>,
}

enum Source {
    Fixed(String),
    /// The metadata server's base URL.
    Metadata(String),
}

#[derive(Deserialize)]
struct Token {
    access_token: String,
    expires_in: u64,
}

impl Credentials {
    /// `GOOGLE_OAUTH_ACCESS_TOKEN` when it is set and not empty, else the
    /// metadata server (of `GCE_METADATA_HOST`, else Google's).
    #[must_use]
    pub fn from_env(clock: Arc<dyn Clock>) -> Self {
        match std::env::var(TOKEN_VAR) {
            Ok(token) if !token.is_empty() => Self::new(Source::Fixed(token), clock),
            _ => {
                let host = std::env::var("GCE_METADATA_HOST");
                let host = host.as_deref().unwrap_or(METADATA_HOST);
                Self::metadata(&format!("http://{host}"), clock)
            }
        }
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
    /// metadata server only when the last one is that close to its end.
    ///
    /// # Errors
    ///
    /// When the metadata server does not answer a token.
    ///
    /// # Panics
    ///
    /// When the lock on the cached token is poisoned.
    pub async fn token(&self) -> anyhow::Result<String> {
        let base = match &self.source {
            Source::Fixed(token) => return Ok(token.clone()),
            Source::Metadata(base) => base,
        };
        let now = self.clock.now();
        if let Some((token, end)) = &*self.cached.lock().unwrap()
            && now + MARGIN < *end
        {
            return Ok(token.clone());
        }
        let url = format!("{base}{TOKEN_PATH}");
        let answer = self
            .http
            .get(&url)
            .header("Metadata-Flavor", "Google")
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .with_context(|| format!("a token from the metadata server {url}"))?;
        let body = answer.bytes().await?;
        let token: Token = serde_json::from_slice(&body)
            .with_context(|| format!("the metadata server's token at {url}"))?;
        let end = now + Duration::from_secs(token.expires_in);
        *self.cached.lock().unwrap() = Some((token.access_token.clone(), end));
        Ok(token.access_token)
    }
}
