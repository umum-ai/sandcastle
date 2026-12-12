//! Builder selection for every instance process.
//!
//! The host supplies the asset exporter and delivery capabilities.
//! Instance settings select the image executor. Retained connections
//! let earlier claims finish after a switch.

mod delivery;
mod google;
mod storage;

use std::{path::Path, sync::Arc};

use anyhow::{Context, bail, ensure};
use async_trait::async_trait;
use sandcastle_core::{
    clock::Clock,
    config::{Output, builder::Builders},
    providers::{Attempt, BuildLog, BuildRequest, Builder, Images, Result, Secrets},
};
use sandcastle_github::actions::{Credential, Workflow};
use sandcastle_local::secrets::secret_file;

pub use delivery::{Delivery, Direct, DockerPull};
pub use google::Google;
use storage::Repository;

pub struct Connections {
    pub instance: String,
    pub clock: Arc<dyn Clock>,
    /// Separate from any App installation or service token.
    pub github_api: String,
    pub google: Option<Google>,
    pub delivery: Arc<dyn Delivery>,
    pub buildx: Option<Arc<dyn Builder>>,
    pub assets: Arc<dyn Builder>,
    pub secrets: Arc<dyn Secrets>,
}

struct Route {
    executor: Arc<dyn Builder>,
    repository: Option<Repository>,
    access: Arc<dyn Secrets>,
}

pub struct Catalog {
    active: Route,
    previous: Vec<Route>,
    assets: Arc<dyn Builder>,
    secrets: Arc<dyn Secrets>,
    delivery: Arc<dyn Delivery>,
}

fn token_file(field: &'static str, file: &str) -> Result<Credential> {
    let path = Path::new(file);
    ensure!(
        path.is_absolute() && path.file_name().is_some(),
        "builder.github_actions.{field} must be an absolute file path"
    );
    let path = path.to_owned();
    Ok(Arc::new(move || {
        let token = secret_file(&path)
            .with_context(|| format!("reading builder.github_actions.{field}"))?
            .with_context(|| format!("missing builder.github_actions.{field}"))?;
        ensure!(
            token.bytes().all(|b| b.is_ascii_graphic()),
            "builder.github_actions.{field} must contain only the token on one line"
        );
        Ok(token)
    }))
}

impl Connections {
    /// # Errors
    ///
    /// Missing provider settings or capabilities. No provider fallback.
    pub fn compose(&self, settings: &Builders) -> Result<Arc<Catalog>> {
        let active = self.route(settings)?;
        let mut previous = Vec::new();
        for connection in &settings.previous {
            ensure!(
                connection.previous.is_empty(),
                "builder.previous cannot be nested"
            );
            previous.push(self.route(connection)?);
        }
        Ok(Arc::new(Catalog {
            active,
            previous,
            assets: self.assets.clone(),
            secrets: self.secrets.clone(),
            delivery: self.delivery.clone(),
        }))
    }

    fn route(&self, settings: &Builders) -> Result<Route> {
        let repository = |name, images: Arc<dyn Images>| Repository {
            name,
            images,
            delivery: self.delivery.clone(),
        };
        match (
            &settings.github_actions,
            &settings.gcp_cloud_build,
            &settings.buildx,
        ) {
            (None, None, Some(_)) => {
                let buildx = self
                    .buildx
                    .as_ref()
                    .context("builder.buildx requires a local Docker daemon")?;
                Ok(Route {
                    executor: buildx.clone(),
                    repository: None,
                    access: self.secrets.clone(),
                })
            }
            (None, Some(config), None) => {
                self.delivery.check(&config.images_repository, true)?;
                let google = Google::for_build(config, self.google.as_ref(), self.clock.clone())?;
                let (build, images) = google.connect(config, &self.instance, self.clock.clone())?;
                Ok(Route {
                    repository: Some(repository(
                        format!("{}/build", config.images_repository),
                        Arc::new(images),
                    )),
                    access: build.secrets.clone(),
                    executor: Arc::new(build),
                })
            }
            (Some(config), None, None) => {
                ensure!(
                    config.dispatch_token_file != config.ghcr_token_file,
                    "builder.github_actions requires separate dispatch_token_file and ghcr_token_file"
                );
                let workflow = Arc::new(Workflow {
                    config: config.clone(),
                    instance: self.instance.clone(),
                    api: self.github_api.clone(),
                    clock: self.clock.clone(),
                    dispatch_token: token_file("dispatch_token_file", &config.dispatch_token_file)?,
                    ghcr_token: token_file("ghcr_token_file", &config.ghcr_token_file)?,
                });
                workflow.validate()?;
                self.delivery
                    .check(&workflow.packages().repository(), config.private)?;
                Ok(Route {
                    repository: Some(repository(
                        workflow.packages().repository(),
                        Arc::new(workflow.packages()),
                    )),
                    executor: workflow,
                    access: Arc::new(Allowed(config.build_secrets.clone())),
                })
            }
            (None, None, None) => {
                bail!("builder.github_actions is required for the default GitHub Actions builder")
            }
            _ => bail!("choose exactly one builder key: github_actions, gcp_cloud_build or buildx"),
        }
    }
}

impl Catalog {
    fn routes(&self) -> impl Iterator<Item = &Route> {
        std::iter::once(&self.active).chain(&self.previous)
    }
}

#[async_trait]
impl Builder for Catalog {
    fn select(&self, output: Output, owner: Option<&str>) -> Result<Option<&dyn Builder>> {
        if output == Output::Assets {
            return Ok(Some(&*self.assets));
        }
        let Some(id) = owner else {
            return Ok(Some(&*self.active.executor));
        };
        let found = self
            .routes()
            .find(|r| r.executor.owner().as_deref() == Some(id));
        if let Some(route) = found {
            return Ok(Some(&*route.executor));
        }
        if self.assets.owner().as_deref() == Some(id) {
            return Ok(Some(&*self.assets));
        }
        bail!("restore the connection for {id} in builder.previous")
    }

    fn image_store(&self, reference: &str) -> Result<Option<&dyn Images>> {
        let Some((repo, _)) = reference.split_once('@') else {
            return Ok(None);
        };
        let store = self
            .routes()
            .filter_map(|r| r.repository.as_ref())
            .find(|r| r.name == repo)
            .with_context(|| format!("restore {repo} in builder.previous before cleanup"))?;
        Ok(Some(store))
    }

    async fn prepare(&self, reference: &str) -> Result<()> {
        if reference.contains('@') {
            self.delivery.prepare(reference).await?;
        }
        Ok(())
    }

    async fn build(&self, request: &BuildRequest) -> Result<(String, BuildLog)> {
        self.select(request.output, None)?
            .context("no builder for this output")?
            .build(request)
            .await
    }

    async fn version(&self) -> Result<String> {
        self.active.executor.version().await
    }

    // A released claim has no owner. Its executor was the adapter's
    // current asset builder. Its tags also identify late local loads.
    async fn find(&self, attempt: &str) -> Result<Attempt> {
        self.assets.find(attempt).await
    }
    fn tag(&self, attempt: &str) -> String {
        self.assets.tag(attempt)
    }
    fn reference(&self, digest: &str) -> String {
        self.assets.reference(digest)
    }
    fn publishes(&self) -> bool {
        self.assets.publishes()
    }
}

struct Allowed(Vec<String>);

#[async_trait]
impl Secrets for Allowed {
    async fn reach(&self, name: &str) -> Result<()> {
        ensure!(
            self.0.iter().any(|s| s == name),
            "{name} is outside builder.github_actions.build_secrets"
        );
        Ok(())
    }
    async fn read(&self, _: &str) -> Result<String> {
        bail!("only the trusted workflow reads Actions build secrets")
    }
}

#[async_trait]
impl Secrets for Catalog {
    async fn reach(&self, name: &str) -> Result<()> {
        self.secrets.reach(name).await
    }
    async fn read(&self, name: &str) -> Result<String> {
        self.secrets.read(name).await
    }
    async fn reach_build(&self, name: &str) -> Result<()> {
        self.active.access.reach_build(name).await
    }
    async fn reach_assets(&self, name: &str) -> Result<()> {
        self.secrets.reach_build(name).await
    }
}
