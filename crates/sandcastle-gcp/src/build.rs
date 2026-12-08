//! The `Builder` on Cloud Build (API v1), images only.
//!
//! A build's context is staged as a gzipped tar in the source bucket, built by
//! the builder identity with one `docker build` step for `linux/amd64`,
//! logging to Cloud Logging only, pushed to `<images_repository>/build`
//! under the attempt's tag, and found again by that tag (`tags` of the
//! build). Its log is Cloud Build's own `logUrl`: the core links it, keeps
//! nothing. The context is removed whatever the build's end. An `assets`
//! build needs the `Registry`, which the gcp adapter has not built yet.

use std::{path::Path, sync::Arc};

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::Method;
use sandcastle_core::{
    clock::Clock,
    config::Output,
    ops::POLL,
    process::ToolFailed,
    providers::{Attempt, BuildLog, BuildRequest, Builder, Result},
    store::Store,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use url::form_urlencoded::byte_serialize;

use crate::credentials::Credentials;

/// The builder's version, a part of every build key: what a build does here.
pub const VERSION: &str = "cloud-build docker linux/amd64 1";

/// The builder image of the one step.
const DOCKER: &str = "gcr.io/cloud-builders/docker";

/// The statuses of a build not ended yet (`Build.Status`).
const RUNNING: [&str; 3] = ["PENDING", "QUEUED", "WORKING"];

pub struct CloudBuild {
    /// Cloud Build's API ([`crate::Endpoints::build`]).
    pub base: String,
    /// `projects/{project}/locations/{region}`.
    pub parent: String,
    /// The Artifact Registry repository of the images (`images_repository`).
    pub images: String,
    /// The builder identity: `projects/{project}/serviceAccounts/{email}`.
    pub builder: String,
    /// The Store of the source bucket, where contexts are staged.
    pub source: Arc<dyn Store>,
    /// The source bucket's name.
    pub source_bucket: String,
    /// The value of the label `sandcastle-instance` on each image.
    pub instance: String,
    pub credentials: Arc<Credentials>,
    pub clock: Arc<dyn Clock>,
}

/// A `Build`, the fields read of it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Build {
    id: String,
    status: String,
    #[serde(default)]
    status_detail: String,
    #[serde(default)]
    log_url: String,
    #[serde(default)]
    results: Results,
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
struct Listed {
    #[serde(default)]
    builds: Vec<Build>,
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
    /// Calls Cloud Build with the token: the answer of a success, else an
    /// error naming the request and Cloud Build's answer.
    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<T> {
        let url = format!("{}/v1/{path}", self.base.trim_end_matches('/'));
        let token = self.credentials.token().await?;
        let mut request = reqwest::Client::new()
            .request(method.clone(), &url)
            .bearer_auth(token);
        if let Some(body) = body {
            request = request
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        let answer = request
            .send()
            .await
            .with_context(|| format!("{method} {url}"))?;
        let status = answer.status();
        let text = answer.text().await?;
        if !status.is_success() {
            bail!("{method} {url}: {status}: {}", text.trim());
        }
        serde_json::from_str(&text).with_context(|| format!("{method} {url}: {text}"))
    }

    /// The `builds.create` body of `request`, its context at `generation`.
    fn create_body(&self, request: &BuildRequest, generation: u64) -> Value {
        let tag = self.tag(&request.attempt);
        let mut args: Vec<String> = ["build", "--platform", "linux/amd64", "-f"]
            .map(String::from)
            .into();
        args.push(request.dockerfile.clone());
        if let Some(target) = &request.target {
            args.extend(["--target".into(), target.clone()]);
        }
        for (key, value) in &request.args {
            args.extend(["--build-arg".into(), format!("{key}={value}")]);
        }
        let label = format!("sandcastle-instance={}", self.instance);
        args.extend([
            "--label".into(),
            label,
            "-t".into(),
            tag.clone(),
            ".".into(),
        ]);
        json!({
            "source": {"storageSource": {
                "bucket": self.source_bucket,
                "object": context_key(&request.attempt),
                // an int64, a string in JSON
                "generation": generation.to_string(),
            }},
            "steps": [{"name": DOCKER, "env": ["DOCKER_BUILDKIT=1"], "args": args}],
            "images": [tag],
            "serviceAccount": self.builder,
            // a build run as a given identity must say where its logs go
            "options": {"logging": "CLOUD_LOGGING_ONLY"},
            "tags": [request.attempt],
        })
    }

    /// Creates the build and polls it, every [`POLL`] on the clock, to its
    /// end.
    async fn run(&self, request: &BuildRequest, generation: u64) -> Result<(String, BuildLog)> {
        let body = self.create_body(request, generation);
        let path = format!("{}/builds", self.parent);
        let created: Operation = self.call(Method::POST, &path, Some(&body)).await?;
        let path = format!("{path}/{}", created.metadata.build.id);
        let build = loop {
            let build: Build = self.call(Method::GET, &path, None).await?;
            if !RUNNING.contains(&build.status.as_str()) {
                break build;
            }
            self.clock.sleep(POLL).await;
        };
        if build.status != "SUCCESS" {
            return Err(ToolFailed {
                message: format!("Cloud Build build {} ended {}", build.id, build.status),
                output: format!("{}\n{}\n", build.status_detail, build.log_url),
            }
            .into());
        }
        Ok((digest(&build)?, BuildLog::Link(build.log_url)))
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

/// The digest of a successful build's one image.
fn digest(build: &Build) -> Result<String> {
    let image = build.results.images.first();
    let image = image.with_context(|| format!("Cloud Build build {} pushed no image", build.id));
    Ok(image?.digest.clone())
}

#[async_trait]
impl Builder for CloudBuild {
    async fn build(&self, request: &BuildRequest) -> Result<(String, BuildLog)> {
        if request.output == Output::Assets {
            bail!(
                "an assets build on gcp needs the Registry (Artifact Registry) of the gcp adapter, not built yet"
            );
        }
        let dir = request.context.clone();
        let bytes = tokio::task::spawn_blocking(move || pack(&dir)).await??;
        let key = context_key(&request.attempt);
        let generation = self.source.put(&key, &bytes, 0)?;
        let built = self.run(request, generation).await;
        // a context left behind costs only storage: the build's end decides
        let _ = self.source.delete(&key, generation);
        built
    }

    /// The newest build tagged `attempt`. A build just created may not show
    /// in a list at once (when is not documented): an empty list is asked
    /// once more after [`POLL`].
    async fn find(&self, attempt: &str) -> Result<Attempt> {
        let filter: String = byte_serialize(format!("tags=\"{attempt}\"").as_bytes()).collect();
        let path = format!("{}/builds?filter={filter}", self.parent);
        let mut listed: Listed = self.call(Method::GET, &path, None).await?;
        if listed.builds.is_empty() {
            self.clock.sleep(POLL).await;
            listed = self.call(Method::GET, &path, None).await?;
        }
        // shortcut: the first is taken as the newest (Cloud Build lists newest first, as `gcloud
        // builds list` shows; the REST reference does not say), one build per attempt anyway
        let Some(build) = listed.builds.first() else {
            return Ok(Attempt::Absent);
        };
        Ok(match build.status.as_str() {
            s if RUNNING.contains(&s) => Attempt::Running,
            "SUCCESS" => {
                self.unstage(attempt)?;
                Attempt::Finished {
                    digest: digest(build)?,
                    log: Some(BuildLog::Link(build.log_url.clone())),
                }
            }
            _ => Attempt::Absent,
        })
    }

    async fn version(&self) -> Result<String> {
        Ok(VERSION.into())
    }

    fn tag(&self, attempt: &str) -> String {
        format!("{}/build:{attempt}", self.images)
    }

    fn reference(&self, digest: &str) -> String {
        format!("{}/build@{digest}", self.images)
    }
}
