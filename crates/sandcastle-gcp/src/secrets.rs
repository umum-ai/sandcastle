//! The `Secrets` on Secret Manager (REST v1): the adopter's secrets of the
//! instance's project that `bootstrap/gcp` granted.
//!
//! Those are `cloud.gcp.env_secrets`, and as build secrets
//! `cloud.gcp.build_secrets`, which only the builder reads: Sandcastle
//! judges their reach and never reads one.
//!
//! The reach of a secret is judged from its metadata alone: it is granted,
//! and `versions.get` of its `latest` version answers that version
//! `ENABLED`; `serve` and the reconcile job hold a metadata-only role on
//! the granted secrets, never `secretAccessor`. A read is
//! `versions.access` of `latest` (`:access`), with the process's token:
//! the converge job's identity, the deployer, holds `secretAccessor` on
//! each granted secret; `sandcastle import` reads with its operator's.

use std::sync::Arc;

use anyhow::{Context, bail};
use async_trait::async_trait;
use base64::Engine as _;
use reqwest::{Method, StatusCode};
use sandcastle_core::{
    config::BUILDER_ACCESS_TOKEN,
    providers::{Result, Secrets},
};
use serde::Deserialize;

use crate::credentials::Credentials;

pub struct SecretManager {
    /// Secret Manager's API ([`crate::Endpoints::secrets`]).
    pub base: String,
    pub project: String,
    /// The secrets `bootstrap/gcp` granted: no other is reached.
    pub granted: Vec<String>,
    /// The build secrets `bootstrap/gcp` granted the builder.
    pub build_granted: Vec<String>,
    pub credentials: Arc<Credentials>,
}

/// A `SecretVersion`, the field read here.
#[derive(Deserialize)]
struct Version {
    #[serde(default)]
    state: String,
}

/// An `AccessSecretVersionResponse`.
#[derive(Deserialize)]
struct Accessed {
    payload: Payload,
}

#[derive(Deserialize)]
struct Payload {
    #[serde(default)]
    data: String,
}

impl SecretManager {
    /// `GET` of `latest` of `name` (`suffix` `""` its metadata, `:access`
    /// its value), refused for a secret not granted: the answer's status
    /// and body. A secret's name is one path segment ([`sandcastle_core::config::secret_name`]).
    async fn latest(&self, name: &str, suffix: &str) -> Result<(StatusCode, String)> {
        if !self.granted.iter().any(|g| g == name) {
            bail!(
                "the secret {name} is not among the Secret Manager secrets bootstrap/gcp granted this instance"
            );
        }
        self.get(name, suffix).await
    }

    /// `GET` of `latest` of `name` (`suffix` as [`SecretManager::latest`]),
    /// whichever list granted it.
    async fn get(&self, name: &str, suffix: &str) -> Result<(StatusCode, String)> {
        anyhow::ensure!(
            sandcastle_core::config::secret_name(name),
            "{name:?} is not a secret's name"
        );
        let url = format!(
            "{}/v1/projects/{}/secrets/{name}/versions/latest{suffix}",
            self.base.trim_end_matches('/'),
            self.project
        );
        let token = self.credentials.token().await?;
        let request = reqwest::Client::new().request(Method::GET, &url);
        // the URL names no value; an error of the send names the secret
        let answer = (request.bearer_auth(token).send().await)
            .with_context(|| format!("asking Secret Manager for the secret {name}"))?;
        let status = answer.status();
        Ok((status, answer.text().await?))
    }

    /// The answer of `versions.get` of `latest` of `name` judged: its
    /// version is `ENABLED`.
    fn enabled(&self, name: &str, (status, body): (StatusCode, String)) -> Result<()> {
        if !status.is_success() {
            return Err(self.refused(name, status, &body));
        }
        let version: Version = serde_json::from_str(&body)
            .with_context(|| format!("the latest version of the secret {name}: {body}"))?;
        if version.state != "ENABLED" {
            bail!(
                "the latest version of the secret {name} is {}, not enabled",
                version.state
            );
        }
        Ok(())
    }

    /// What a refusal of Secret Manager means for `name`, its answer kept
    /// (an error's body holds no value).
    fn refused(&self, name: &str, status: StatusCode, body: &str) -> anyhow::Error {
        let project = &self.project;
        match status {
            StatusCode::NOT_FOUND => anyhow::anyhow!(
                "the secret {name} does not exist in the project {project}, or has no version"
            ),
            StatusCode::FORBIDDEN => anyhow::anyhow!(
                "the secret {name} of the project {project} is denied to this identity: {}",
                body.trim()
            ),
            _ => anyhow::anyhow!(
                "Secret Manager answered {status} for the secret {name}: {}",
                body.trim()
            ),
        }
    }
}

#[async_trait]
impl Secrets for SecretManager {
    async fn reach(&self, name: &str) -> Result<()> {
        let answer = self.latest(name, "").await?;
        self.enabled(name, answer)
    }

    async fn reach_build(&self, source: &str) -> Result<()> {
        if source == BUILDER_ACCESS_TOKEN {
            return Ok(());
        }
        if !self.build_granted.iter().any(|g| g == source) {
            bail!(
                "the secret {source} is not among the build secrets bootstrap/gcp granted this instance's builder"
            );
        }
        let answer = self.get(source, "").await?;
        self.enabled(source, answer)
    }

    async fn read(&self, name: &str) -> Result<String> {
        let (status, body) = self.latest(name, ":access").await?;
        if !status.is_success() {
            return Err(self.refused(name, status, &body));
        }
        // the body holds the value: no error quotes it
        let Ok(accessed) = serde_json::from_str::<Accessed>(&body) else {
            bail!("Secret Manager's answer for the secret {name} is not a secret version");
        };
        let bytes = base64::engine::general_purpose::STANDARD.decode(accessed.payload.data);
        let text = bytes.ok().and_then(|b| String::from_utf8(b).ok());
        text.with_context(|| format!("the value of the secret {name} is not UTF-8 text"))
    }
}
