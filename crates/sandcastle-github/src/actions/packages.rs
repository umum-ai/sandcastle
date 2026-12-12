//! GHCR versions. Deleting a version removes all its tags, so require
//! exclusive ownership and address the version by immutable numeric ID.

use anyhow::{Context, ensure};
use async_trait::async_trait;
use reqwest::{Method, StatusCode};
use sandcastle_core::providers::{Image, Images, Result};
use serde_json::Value;

use super::{Credential, get, request};

pub struct Packages {
    pub(super) api: String,
    pub(super) org: String,
    pub(super) package: String,
    pub(super) credential: Credential,
}

impl Packages {
    #[must_use]
    pub fn repository(&self) -> String {
        format!("ghcr.io/{}/{}", self.org, self.package)
    }

    fn path(&self) -> String {
        format!("/orgs/{}/packages/container/{}", self.org, self.package)
    }

    pub(super) async fn metadata(&self) -> Result<Value> {
        get(&self.api, &self.path(), &(self.credential)("packages")?).await
    }

    async fn versions(&self) -> Result<Vec<(u64, Image)>> {
        let mut versions = Vec::new();
        let token = (self.credential)("packages")?;
        for page in 1.. {
            let path = format!("{}/versions?per_page=100&page={page}", self.path());
            let data = get(&self.api, &path, &token).await?;
            let batch = data.as_array().context("missing GHCR versions")?;
            for v in batch {
                let version = v["id"].as_u64().context("invalid GHCR version")?;
                let id = v["name"].as_str().context("missing GHCR digest")?;
                ensure!(
                    id.strip_prefix("sha256:").is_some_and(|s| s.len() == 64
                        && s.bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())),
                    "invalid GHCR digest"
                );
                let tags = v["metadata"]["container"]["tags"]
                    .as_array()
                    .context("missing GHCR tags")?;
                let tags = tags
                    .iter()
                    .map(|t| {
                        Ok(format!(
                            "{}:{}",
                            self.repository(),
                            t.as_str().context("invalid GHCR tag")?
                        ))
                    })
                    .collect::<Result<_>>()?;
                versions.push((
                    version,
                    Image {
                        id: id.into(),
                        tags,
                    },
                ));
            }
            if batch.len() < 100 {
                break;
            }
        }
        Ok(versions)
    }

    pub(super) async fn digest(&self, tag: &str) -> Result<Option<String>> {
        Ok(self
            .list()
            .await?
            .into_iter()
            .find(|i| i.tags.iter().any(|t| t == tag))
            .map(|i| i.id))
    }
}

#[async_trait]
impl Images for Packages {
    async fn list(&self) -> Result<Vec<Image>> {
        Ok(self
            .versions()
            .await?
            .into_iter()
            .map(|(_, image)| image)
            .collect())
    }

    async fn untag(&self, tag: &str) -> Result<bool> {
        self.untag_from(tag, "").await
    }

    async fn untag_from(&self, tag: &str, id: &str) -> Result<bool> {
        for (version, image) in self.versions().await? {
            if (!id.is_empty() && image.id != id) || !image.tags.iter().any(|t| t == tag) {
                continue;
            }
            ensure!(
                image.tags.len() == 1,
                "GHCR version has other tags, retaining {tag}"
            );
            let path = format!("{}/versions/{version}", self.path());
            let call = request(
                &self.api,
                Method::DELETE,
                &path,
                &(self.credential)("packages")?,
            )?;
            let status = call.send().await?.status();
            ensure!(
                status.is_success() || status == StatusCode::NOT_FOUND,
                "deleting GHCR version: {status}"
            );
            return Ok(status.is_success());
        }
        Ok(false)
    }
}
