//! The `Images` on Artifact Registry (REST v1).
//!
//! The stagings' images are the versions of the package `build` of the
//! images repository, Sandcastle's tags on them
//! `<images_repository>/build:<attempt>` (`Builder::tag`). A tag is removed by its name (`tags.delete`); a version is deleted only
//! once no tag is left on it (`versions.delete`, never `force`): Artifact
//! Registry refuses to delete a tagged version without it (it accepts the
//! request and its operation ends in `FAILED_PRECONDITION`, as the contract
//! run found), so a version a tag that is not ours still names stays, and
//! that is done, not an error.
//! A version already gone is done too; any other failure leaves the removal
//! outstanding for a later pass.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::{Method, StatusCode};
use sandcastle_core::{
    clock::Clock,
    ops::POLL,
    providers::{Image, Images, Result},
};
use serde::{Deserialize, de::DeserializeOwned};
use url::form_urlencoded::byte_serialize;

use crate::credentials::Credentials;

/// The package of the stagings' images in the images repository.
pub const PACKAGE: &str = "build";

pub struct ArtifactImages {
    /// Artifact Registry's API ([`crate::Endpoints::artifacts`]).
    pub base: String,
    /// `projects/{project}/locations/{region}/repositories/{repo}/packages/build`.
    pub package: String,
    /// `images_repository`: `<region>-docker.pkg.dev/<project>/<repo>`.
    pub images: String,
    pub credentials: Arc<Credentials>,
    pub clock: Arc<dyn Clock>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tags {
    #[serde(default)]
    tags: Vec<Tag>,
    next_page_token: Option<String>,
}

/// A `Tag`: its name and the name of the version it points to.
#[derive(Deserialize)]
struct Tag {
    name: String,
    version: String,
}

/// A long-running `Operation`, the fields read here.
#[derive(Deserialize)]
struct Operation {
    name: String,
    #[serde(default)]
    done: bool,
    error: Option<Status>,
}

/// A `google.rpc.Status`.
#[derive(Deserialize)]
struct Status {
    code: i32,
    #[serde(default)]
    message: String,
}

/// `FAILED_PRECONDITION` and `NOT_FOUND` of `google.rpc.Code`, a delete's
/// operation's errors: a version kept by a tag ("Cannot delete version …
/// because it is tagged."), or already gone.
const DONE_CODES: [i32; 2] = [9, 5];

/// The last segment of a resource name.
fn last(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// Whether `id` is one segment Artifact Registry takes as a tag or a
/// version (`sha256:<hex>`, a Docker tag): nothing to escape in a path.
fn segment(id: &str) -> bool {
    !id.is_empty()
        && (id.chars()).all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | ':'))
}

impl ArtifactImages {
    /// Sends a request with the token: the answer's status and body.
    async fn send(&self, method: Method, path: &str) -> Result<(StatusCode, String, String)> {
        let url = format!("{}/v1/{path}", self.base.trim_end_matches('/'));
        let token = self.credentials.token().await?;
        // A client per call: a pool would hold connections of another runtime.
        let request = reqwest::Client::new().request(method.clone(), &url);
        let answer =
            (request.bearer_auth(token).send().await).with_context(|| format!("{method} {url}"))?;
        let status = answer.status();
        Ok((status, answer.text().await?, format!("{method} {url}")))
    }

    /// The JSON of a successful answer; else an error naming the request and
    /// Artifact Registry's answer.
    async fn call<T: DeserializeOwned>(&self, method: Method, path: &str) -> Result<T> {
        let (status, text, request) = self.send(method, path).await?;
        if !status.is_success() {
            bail!("{request}: {status}: {}", text.trim());
        }
        serde_json::from_str(&text).with_context(|| format!("{request}: {text}"))
    }

    /// The operation `operation` once done, read every [`POLL`] on the clock.
    async fn finish(&self, mut operation: Operation) -> Result<Operation> {
        while !operation.done {
            operation = self.call(Method::GET, &operation.name).await?;
            if !operation.done {
                self.clock.sleep(POLL).await;
            }
        }
        Ok(operation)
    }
}

#[async_trait]
impl Images for ArtifactImages {
    /// Every tagged version of the package, each with its tags; a version
    /// with no tag is not listed.
    async fn list(&self) -> Result<Vec<Image>> {
        let first = format!("{}/tags?pageSize=1000", self.package);
        let mut path = first.clone();
        let mut images: BTreeMap<String, Vec<String>> = BTreeMap::new();
        loop {
            let page: Tags = self.call(Method::GET, &path).await?;
            for tag in page.tags {
                let name = format!("{}/{PACKAGE}:{}", self.images, last(&tag.name));
                images
                    .entry(last(&tag.version).into())
                    .or_default()
                    .push(name);
            }
            match page.next_page_token.filter(|t| !t.is_empty()) {
                Some(token) => {
                    let token: String = byte_serialize(token.as_bytes()).collect();
                    path = format!("{first}&pageToken={token}");
                }
                None => break,
            }
        }
        Ok(images
            .into_iter()
            .map(|(id, tags)| Image { id, tags })
            .collect())
    }

    async fn untag(&self, tag: &str) -> Result<bool> {
        let prefix = format!("{}/{PACKAGE}:", self.images);
        let Some(id) = tag.strip_prefix(&prefix).filter(|id| segment(id)) else {
            bail!("{tag} is not a tag of Sandcastle's images ({prefix}<tag>)");
        };
        let path = format!("{}/tags/{id}", self.package);
        let (status, text, request) = self.send(Method::DELETE, &path).await?;
        match status {
            s if s.is_success() => Ok(true),
            StatusCode::NOT_FOUND => Ok(false),
            s => bail!("{request}: {s}: {}", text.trim()),
        }
    }

    async fn delete(&self, id: &str) -> Result<()> {
        if !segment(id) {
            bail!("{id} is not an image's id (sha256:<hex>)");
        }
        // never `force`: that would take the tags on it with it
        let path = format!("{}/versions/{id}", self.package);
        let (status, text, request) = self.send(Method::DELETE, &path).await?;
        match status {
            StatusCode::NOT_FOUND => return Ok(()),
            s if s.is_success() => {}
            s => bail!("{request}: {s}: {}", text.trim()),
        }
        let operation: Operation =
            serde_json::from_str(&text).with_context(|| format!("{request}: {text}"))?;
        match self.finish(operation).await?.error {
            Some(e) if !DONE_CODES.contains(&e.code) => {
                bail!("{request}: the operation failed: {} {}", e.code, e.message)
            }
            _ => Ok(()),
        }
    }
}

impl ArtifactImages {
    /// Resolve the exact attempt tag, without listing unrelated stagings.
    pub(crate) async fn digest(&self, attempt: &str) -> Result<Option<String>> {
        use sandcastle_core::{
            again::{heard, read},
            answer::whole,
        };
        anyhow::ensure!(segment(attempt), "invalid image attempt");
        let path = format!("{}/tags/{attempt}", self.package);
        let url = format!("{}/v1/{path}", self.base.trim_end_matches('/'));
        read(
            &format!("reading Artifact Registry tag {attempt}"),
            || async {
                let token = heard(self.credentials.token()).await??;
                let answer = whole(reqwest::Client::new().get(&url).bearer_auth(token)).await?;
                if answer.status == StatusCode::NOT_FOUND {
                    return Ok(None);
                }
                anyhow::ensure!(answer.status.is_success(), "GET {url}: {}", answer.status);
                let tag: Tag = serde_json::from_slice(&answer.body)?;
                let prefix = format!("{}/versions/sha256:", self.package);
                let hex = tag
                    .version
                    .strip_prefix(&prefix)
                    .context("unexpected image version")?;
                anyhow::ensure!(
                    tag.name == path
                        && hex.len() == 64
                        && hex.bytes().all(|b| b.is_ascii_hexdigit()),
                    "invalid image tag or digest"
                );
                Ok(Some(format!("sha256:{hex}")))
            },
        )
        .await
    }
}
