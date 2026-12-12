//! GCP builds on Cloud Build (API v1) with optional GitHub Actions for
//! images. Both use the same staging, secret and publication boundaries.
//!
//! A build's context is staged as a gzipped tar in the source bucket, built by
//! the builder identity with one `docker build` step for `linux/amd64`,
//! logging to Cloud Logging only, pushed to `<images_repository>/build`
//! under the attempt's tag, and found again by that tag (`tags` of the
//! build). Its log is Cloud Build's own `logUrl`: the core links it, keeps
//! nothing. The context is removed whatever the build's end.
//!
//! An `assets` build publishes its asset bundle itself
//! ([`Builder::publishes`]): its `docker build` step exports the target
//! stage's files (`--output type=local`) and the asset publishing step
//! (`publish.sh`, [`PUBLISH`]) pushes them as the asset bundle at the
//! request's destination, the attempt's tag in the incarnation's package.
//! Such a build is tagged with its package too (`assets-<inc>`), so that a
//! successful one is found again: its digest is that of the destination's
//! tag in Artifact Registry, whatever `results.images` holds.
//!
//! A build's build secrets ([`secrets`]) are fetched by steps of its own,
//! as the builder; `builder-access-token` is minted for the build alone
//! ([`token`]).
//!
//! The reads (a build polled or searched by its tag, the digest at a tag,
//! the metadata of a secret) are asked again after a fault that may pass
//! ([`sandcastle_core::again`]); what makes or removes something is sent once.

mod actions;
mod body;
mod secrets;
mod token;

use std::{path::Path, sync::Arc};

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::StatusCode;
use sandcastle_core::{
    again::{heard, read},
    answer::whole,
    builds::{Unpublished, Unread},
    clock::Clock,
    config::{ImageBuilder, Output},
    ops::POLL,
    process::ToolFailed,
    providers::{Attempt, BuildLog, BuildRequest, Builder, Registry, Result},
    store::Store,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use url::form_urlencoded::byte_serialize;

use crate::{credentials::Credentials, secrets::SecretManager};

/// The builder's version, a part of every build key: what a build does here.
pub const VERSION: &str = "cloud-build docker linux/amd64 1";

/// The builder image of the one step.
const DOCKER: &str = "gcr.io/cloud-builders/docker";

/// The image of the asset publishing step: bash, curl, python3 and gcloud.
const GCLOUD: &str = "gcr.io/cloud-builders/gcloud";

/// The `id` of the asset publishing step.
pub const PUBLISH: &str = "sandcastle-publish-assets";

/// Where the build step exports an asset build's files, in the workspace.
const EXPORTED: &str = "/workspace/.sandcastle-assets";

/// The prefix of the tag naming an asset build's package (its incarnation).
const PACKAGE_TAG: &str = "assets-";

/// The statuses of a build not ended yet (`Build.Status`).
const RUNNING: [&str; 3] = ["PENDING", "QUEUED", "WORKING"];

pub struct CloudBuild {
    pub image_builder: ImageBuilder,
    pub github: String,
    pub registry: crate::images::ArtifactImages,
    /// Cloud Build's API ([`crate::Endpoints::build`]).
    pub base: String,
    /// `projects/{project}/locations/{region}`.
    pub parent: String,
    /// The builder identity: `projects/{project}/serviceAccounts/{email}`.
    pub builder: String,
    /// The Store of the source bucket, where contexts are staged.
    pub source: Arc<dyn Store>,
    /// The source bucket's name.
    pub source_bucket: String,
    /// The value of the label `sandcastle-instance` on each image.
    pub instance: String,
    /// Where an asset build's bundle is found by its destination's tag.
    pub assets: Arc<dyn Registry>,
    /// The adopter's secrets: a build secret's source judged before its
    /// build, the token secret's versions.
    pub secrets: Arc<SecretManager>,
    /// IAM Credentials' API ([`crate::Endpoints::iam`]).
    pub iam: String,
    /// The token secret (`cloud.gcp.build_token_secret`).
    pub token_secret: Option<String>,
    pub credentials: Arc<Credentials>,
    pub clock: Arc<dyn Clock>,
}

/// A `Build`, the fields read of it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Build {
    id: String,
    #[serde(default)]
    tags: Vec<String>,
    status: String,
    #[serde(default)]
    status_detail: String,
    #[serde(default)]
    log_url: String,
    #[serde(default)]
    results: Results,
    #[serde(default)]
    steps: Vec<Step>,
}

/// A `BuildStep`, the fields read of it: its `status` is set when the
/// build ends.
#[derive(Deserialize)]
struct Step {
    #[serde(default)]
    id: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Deserialize, Default)]
struct Results {
    #[serde(default)]
    images: Vec<Built>,
}

#[derive(Deserialize)]
struct Built {
    digest: String,
}

/// The `Operation` of `builds.create`: its metadata is a
/// `BuildOperationMetadata`, holding the build.
#[derive(Deserialize)]
struct Operation {
    metadata: Metadata,
}

#[derive(Deserialize)]
struct Metadata {
    build: Build,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    #[serde(default)]
    builds: Vec<Build>,
    #[serde(default)]
    next_page_token: String,
}

/// The object a context of `attempt` is staged as.
fn context_key(attempt: &str) -> String {
    format!("contexts/{attempt}.tgz")
}

/// The files under `dir` as a gzipped tar, links kept as links.
fn pack(dir: &Path) -> std::io::Result<Vec<u8>> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    tar.follow_symlinks(false);
    tar.append_dir_all(".", dir)?;
    tar.into_inner()?.finish()
}

impl CloudBuild {
    /// The JSON of a successful answer to the read `what`, a `GET` of `url`.
    async fn read<T: DeserializeOwned>(&self, what: &str, url: &str) -> Result<T> {
        read(what, || async {
            let token = heard(self.credentials.token()).await??;
            let request = reqwest::Client::new().get(url).bearer_auth(token);
            let answer = whole(request).await?;
            let (status, text) = (answer.status, answer.text());
            anyhow::ensure!(status.is_success(), "answered {status}: {text}");
            serde_json::from_slice(&answer.body)
                .with_context(|| format!("its answer cannot be read: {text}"))
        })
        .await
    }

    /// `POST` of `body` to `url` with the process's token, sent once: the
    /// answer's status and body, an error of the send naming the request.
    async fn post(&self, url: &str, body: &Value) -> Result<(StatusCode, String)> {
        let token = self.credentials.token().await?;
        let answer = reqwest::Client::new()
            .post(url)
            .bearer_auth(token)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        let status = answer.status();
        Ok((status, answer.text().await?))
    }

    /// The URL of the builds.
    fn builds(&self) -> String {
        let base = self.base.trim_end_matches('/');
        format!("{base}/v1/{}/builds", self.parent)
    }

    /// Creates the build: its id, or `Ok(Err(_))` when Cloud Build refused
    /// it with a client error, so no build exists. An error leaves it
    /// unknown whether one exists: an answer lost, a server's error.
    async fn create(
        &self,
        request: &BuildRequest,
        generation: u64,
        token: Option<&str>,
    ) -> Result<Result<String>> {
        let body = self.create_body(request, generation, token);
        let url = self.builds();
        let (status, text) = self.post(&url, &body).await?;
        let failed = || anyhow::anyhow!("POST {url}: {status}: {}", text.trim());
        if status.is_client_error() && status != StatusCode::REQUEST_TIMEOUT {
            return Ok(Err(failed()));
        }
        if !status.is_success() {
            return Err(failed());
        }
        let created: Operation =
            serde_json::from_str(&text).with_context(|| format!("POST {url}: {text}"))?;
        Ok(Ok(created.metadata.build.id))
    }

    /// The newest build tagged `attempt`: the list is followed, each page a
    /// read of its own, until one holds a build, as a page may be empty and
    /// still name a next one.
    async fn tagged(&self, attempt: &str) -> Result<Option<Build>> {
        let filter: String = byte_serialize(format!("tags=\"{attempt}\"").as_bytes()).collect();
        let first = format!("{}?filter={filter}", self.builds());
        let what = format!("looking for the Cloud Build build of {attempt}");
        let mut url = first.clone();
        loop {
            let page: Listed = self.read(&what, &url).await?;
            // shortcut: the first is taken as the newest (Cloud Build lists newest first, as `gcloud
            // builds list` shows; the REST reference does not say), one build per attempt anyway
            let newest = page.builds.into_iter().next();
            if newest.is_some() || page.next_page_token.is_empty() {
                return Ok(newest);
            }
            let next: String = byte_serialize(page.next_page_token.as_bytes()).collect();
            url = format!("{first}&pageToken={next}");
        }
    }

    /// Polls the build `id`, every [`POLL`] on the clock, to its end. An
    /// error leaves its end unknown.
    async fn poll(&self, id: &str) -> Result<Build> {
        let (what, url) = (
            format!("reading the Cloud Build build {id}"),
            format!("{}/{id}", self.builds()),
        );
        loop {
            let build: Build = self.read(&what, &url).await?;
            if !RUNNING.contains(&build.status.as_str()) {
                return Ok(build);
            }
            self.clock.sleep(POLL).await;
        }
    }

    /// What the ended `build` of `request` made.
    async fn ended(&self, request: &BuildRequest, build: Build) -> Result<(String, BuildLog)> {
        if build.status != "SUCCESS" {
            let mut message = format!("Cloud Build build {} ended {}", build.id, build.status);
            if let Some(source) = secrets::failed_fetch(&build) {
                message = format!("{message}: the build secret {source} could not be fetched");
            }
            return Err(ToolFailed {
                message,
                output: format!("{}\n{}\n", build.status_detail, build.log_url),
            }
            .into());
        }
        // what it published is unknown when its tag cannot be read, absent
        // when it is not there: a sweep removed that digest meanwhile
        let made = self.made(&build, &request.attempt).await.map_err(|e| {
            let at = format!("reading the tag {} of {}", request.attempt, build.id);
            e.context(Unread(at))
        })?;
        let made = made.ok_or_else(|| {
            Unpublished(format!(
                "Cloud Build build {} published nothing at the tag {} of its package",
                build.id, request.attempt
            ))
        })?;
        Ok((made, BuildLog::Link(build.log_url)))
    }

    /// The digest of what the successful `build` of `attempt` made: its
    /// image's, or the asset bundle's at its destination's tag; `None` when
    /// that tag is not there.
    async fn made(&self, build: &Build, attempt: &str) -> Result<Option<String>> {
        let package = build.tags.iter().find_map(|t| t.strip_prefix(PACKAGE_TAG));
        match package {
            Some(inc) => {
                let what = format!("reading the tag {}", self.assets.destination(inc, attempt));
                read(&what, || self.assets.find(inc, attempt)).await
            }
            None => digest(build).map(Some),
        }
    }

    /// Removes the staged context of `attempt`, if it is there.
    fn unstage(&self, attempt: &str) -> Result<()> {
        let key = context_key(attempt);
        if let Some(found) = self.source.get(&key)? {
            self.source.delete(&key, found.generation)?;
        }
        Ok(())
    }
}

/// `e`, which leaves the end of the build of `attempt` unknown: the build
/// may still be queued and need its context and token version, so its
/// claim stays, and the `find` that sees it end removes them (the version
/// else the next mint).
fn unknown(attempt: &str, e: anyhow::Error) -> anyhow::Error {
    e.context(Unread(format!(
        "the end of the build of {attempt} is unknown"
    )))
}

/// The digest of a successful build's one image.
fn digest(build: &Build) -> Result<String> {
    let image = build.results.images.first();
    let image = image.with_context(|| format!("Cloud Build build {} pushed no image", build.id));
    Ok(image?.digest.clone())
}

#[async_trait]
impl Builder for CloudBuild {
    async fn build(&self, request: &BuildRequest) -> Result<(String, BuildLog)> {
        if request.output == Output::Assets && request.destination.is_none() {
            bail!("an assets build on gcp publishes its asset bundle: it needs a destination");
        }
        self.judge(request).await?;
        let dir = request.context.clone();
        let bytes = tokio::task::spawn_blocking(move || pack(&dir)).await??;
        let key = context_key(&request.attempt);
        let generation = self.source.put(&key, &bytes, 0)?;
        let built = match self.mint(request).await {
            Ok(token) => {
                let result = if request.output == Output::Image
                    && let ImageBuilder::GithubActions(actions) = &self.image_builder
                {
                    let result = self
                        .workflow(actions, request, generation, token.as_deref())
                        .await;
                    if matches!(&result, Err(e) if e.is::<Unread>()) {
                        return result;
                    }
                    result
                } else {
                    let ended = match self.create(request, generation, token.as_deref()).await {
                        Ok(Ok(id)) => match self.poll(&id).await {
                            Ok(build) => Ok(build),
                            Err(e) => return Err(unknown(&request.attempt, e)),
                        },
                        Ok(Err(refused)) => Err(refused),
                        Err(e) => return Err(unknown(&request.attempt, e)),
                    };
                    match ended {
                        Ok(build) => self.ended(request, build).await,
                        Err(e) => Err(e),
                    }
                };
                if let Some(version) = token {
                    let _ = self.destroy(&version).await;
                }
                result
            }
            Err(e) => Err(e),
        };
        // a context left behind costs only storage: the build's end decides
        let _ = self.source.delete(&key, generation);
        built
    }

    /// The newest build tagged `attempt`. A build just created may not show
    /// in a list at once (when is not documented): a list with none is asked
    /// for once more after [`POLL`].
    async fn find(&self, attempt: &str) -> Result<Attempt> {
        if attempt.starts_with(actions::PREFIX) {
            return self.find_workflow(attempt).await;
        }
        let mut found = self.tagged(attempt).await?;
        if found.is_none() {
            self.clock.sleep(POLL).await;
            found = self.tagged(attempt).await?;
        }
        let Some(build) = found else {
            return Ok(Attempt::Absent);
        };
        if !RUNNING.contains(&build.status.as_str())
            && let Some(version) = secrets::token_version(&build)
        {
            // its version, kept by an execution that lost the build's end
            let _ = self.destroy(version).await;
        }
        if RUNNING.contains(&build.status.as_str()) {
            return Ok(Attempt::Running);
        }
        // ended: its context, kept while its end was unknown, goes; one left
        // behind costs only storage
        if let Err(e) = self.unstage(attempt) {
            eprintln!("removing the staged context of {attempt}: {e:#}");
        }
        Ok(match build.status.as_str() {
            "SUCCESS" => {
                // none: its asset bundle is gone from its tag
                let log = Some(BuildLog::Link(build.log_url.clone()));
                (self.made(&build, attempt).await?)
                    .map_or(Attempt::Absent, |digest| Attempt::Finished { digest, log })
            }
            _ => Attempt::Absent,
        })
    }

    fn attempt_prefix(&self, output: Output) -> &'static str {
        match (&self.image_builder, output) {
            (ImageBuilder::GithubActions(_), Output::Image) => actions::PREFIX,
            _ => "",
        }
    }

    async fn version(&self) -> Result<String> {
        Ok(match &self.image_builder {
            ImageBuilder::CloudBuild => VERSION.into(),
            ImageBuilder::GithubActions(a) => {
                format!("{VERSION} + github-actions 1 {}@{}", a.repo, a.branch)
            }
        })
    }

    fn publishes(&self) -> bool {
        true
    }

    fn tag(&self, attempt: &str) -> String {
        format!("{}/build:{attempt}", self.registry.images)
    }

    fn reference(&self, digest: &str) -> String {
        format!("{}/build@{digest}", self.registry.images)
    }
}
