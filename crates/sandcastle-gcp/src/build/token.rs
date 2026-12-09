//! `builder-access-token`: an access token of the builder, minted for one
//! build by the execution (the deployer, `iam.serviceAccountTokenCreator`
//! on the builder alone) right before `builds.create`, through IAM
//! Credentials' `generateAccessToken`.
//!
//! The token goes to the build through a version of the token secret
//! (`cloud.gcp.build_token_secret`) the execution adds, which the build's
//! fetch step reads by its number; the version is destroyed when the build
//! ends. Each mint first destroys the secret's enabled versions older than
//! the longest lifetime, by the clock: those a dead execution left.

use std::time::Duration;

use anyhow::{Context, bail};
use base64::Engine as _;
use reqwest::Method;
use sandcastle_core::{
    config::BUILDER_ACCESS_TOKEN,
    providers::{BuildRequest, Result},
    staging::parse_rfc3339,
};
use serde::Deserialize;
use serde_json::{Value, json};
use url::form_urlencoded::byte_serialize;

use super::CloudBuild;

/// The token's one scope: Cloud Storage's objects, read only (no Secret
/// Manager, no push, no `generateAccessToken`).
pub const SCOPE: &str = "https://www.googleapis.com/auth/devstorage.read_only";

/// The token's lifetime: Cloud Build's default timeout (the body sets
/// none), the longest `generateAccessToken` gives by default.
pub const LIFETIME: Duration = Duration::from_secs(3600);

/// `GenerateAccessTokenResponse`, the field read of it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Minted {
    access_token: String,
}

/// A `SecretVersion`, the fields read of it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Version {
    name: String,
    #[serde(default)]
    create_time: String,
}

/// A `ListSecretVersionsResponse`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    #[serde(default)]
    versions: Vec<Version>,
    #[serde(default)]
    next_page_token: String,
}

impl CloudBuild {
    /// The token secret's version holding a token minted for `request`'s
    /// build, its number, when the build names `builder-access-token`: an
    /// error names it, never a token.
    pub(super) async fn mint(&self, request: &BuildRequest) -> Result<Option<String>> {
        if !request.secrets.values().any(|s| s == BUILDER_ACCESS_TOKEN) {
            return Ok(None);
        }
        let minted = self.minted().await;
        let minted = minted.with_context(|| format!("the build secret {BUILDER_ACCESS_TOKEN}"))?;
        Ok(Some(minted))
    }

    /// Destroys the token secret's version `version`.
    pub(super) async fn destroy(&self, version: &str) -> Result<()> {
        let url = format!("{}/versions/{version}:destroy", self.token_secret()?);
        self.ok(Method::POST, &url, Some(&json!({}))).await?;
        Ok(())
    }

    async fn minted(&self) -> Result<String> {
        self.sweep().await?;
        let token = self.generate().await?;
        let data = base64::engine::general_purpose::STANDARD.encode(token);
        let body = json!({"payload": {"data": data}});
        let url = format!("{}:addVersion", self.token_secret()?);
        let added = self.ok(Method::POST, &url, Some(&body)).await?;
        let added: Version = serde_json::from_str(&added)
            .with_context(|| format!("POST {url}: no secret version: {added}"))?;
        // the name holds the project's number: its last segment is the version
        let version = added.name.rsplit('/').next().unwrap_or_default();
        Ok(version.to_owned())
    }

    /// The token secret's resource URL.
    fn token_secret(&self) -> Result<String> {
        let secret = self.token_secret.as_deref();
        let secret = secret.context("the settings name no token secret (build_token_secret)")?;
        let base = self.secrets.base.trim_end_matches('/');
        let project = &self.secrets.project;
        Ok(format!("{base}/v1/projects/{project}/secrets/{secret}"))
    }

    /// An access token of the builder, [`SCOPE`] for [`LIFETIME`].
    async fn generate(&self) -> Result<String> {
        let email = self.builder.rsplit('/').next().unwrap_or_default();
        let url = format!(
            "{}/v1/projects/-/serviceAccounts/{email}:generateAccessToken",
            self.iam.trim_end_matches('/')
        );
        let lifetime = format!("{}s", LIFETIME.as_secs());
        let body = json!({"scope": [SCOPE], "lifetime": lifetime});
        let answer = self.ok(Method::POST, &url, Some(&body)).await?;
        // the answer holds the token: no error quotes it
        let Ok(minted) = serde_json::from_str::<Minted>(&answer) else {
            bail!("POST {url}: the answer is no access token");
        };
        Ok(minted.access_token)
    }

    /// Destroys the token secret's enabled versions older than
    /// [`LIFETIME`]: their tokens are dead, their builds ended. Every page
    /// is listed before the first destroy, which would move the filtered
    /// list under its pages.
    async fn sweep(&self) -> Result<()> {
        let secret = self.token_secret()?;
        let filter: String = byte_serialize(b"state:ENABLED").collect();
        let now = self.clock.now();
        let (mut dead, mut page) = (Vec::new(), String::new());
        loop {
            let mut url = format!("{secret}/versions?filter={filter}");
            if !page.is_empty() {
                url = format!("{url}&pageToken={page}");
            }
            let listed = self.ok(Method::GET, &url, None).await?;
            let listed: Listed = serde_json::from_str(&listed)
                .with_context(|| format!("GET {url}: no list of versions: {listed}"))?;
            dead.extend(listed.versions.into_iter().filter(|v| {
                let created = parse_rfc3339(&v.create_time);
                created.is_some_and(|c| c + LIFETIME < now)
            }));
            if listed.next_page_token.is_empty() {
                break;
            }
            page = byte_serialize(listed.next_page_token.as_bytes()).collect();
        }
        for version in dead {
            self.destroy(version.name.rsplit('/').next().unwrap_or_default())
                .await?;
        }
        Ok(())
    }

    /// `method` of `url` with `body`: the answer of a success, else an
    /// error naming the request and the answer (an error's body holds no
    /// token).
    async fn ok(&self, method: Method, url: &str, body: Option<&Value>) -> Result<String> {
        let (status, text) = self.send(method.clone(), url, body).await?;
        if !status.is_success() {
            bail!("{method} {url}: {status}: {}", text.trim());
        }
        Ok(text)
    }
}
