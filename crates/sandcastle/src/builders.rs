//! Composition for every instance process. Hosting supplies capabilities,
//! including the existing asset path. Only instance builder settings choose
//! an image executor. A retained connection can finish earlier claims.

mod google;
mod storage;

use std::{path::Path, sync::Arc};

use anyhow::{Context, bail, ensure};
use async_trait::async_trait;
use sandcastle_core::{
    clock::Clock,
    config::{
        Output,
        builder::{Builders, Provider},
    },
    process::{Cmd, Launcher},
    providers::{Attempt, BuildLog, BuildRequest, Builder, Images, Result, Secrets},
};
use sandcastle_github::actions::Workflow;
use sandcastle_local::secrets::secret;

pub use google::Google;
use storage::Repository;

pub struct Connections {
    pub instance: String,
    pub clock: Arc<dyn Clock>,
    /// Separate from any App installation or service token.
    pub github_api: String,
    pub google: Option<Google>,
    pub docker: Option<Arc<dyn Launcher>>,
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
    docker: Option<Arc<dyn Launcher>>,
}

impl Connections {
    /// # Errors
    ///
    /// Missing provider settings or capabilities. No provider fallback.
    pub fn compose(&self, settings: &Builders) -> Result<Arc<Catalog>> {
        let active = self.route(settings)?;
        let previous = settings
            .previous
            .iter()
            .map(|c| self.route(c))
            .collect::<Result<_>>()?;
        Ok(Arc::new(Catalog {
            active,
            previous,
            assets: self.assets.clone(),
            secrets: self.secrets.clone(),
            docker: self.docker.clone(),
        }))
    }

    fn route(&self, settings: &Builders) -> Result<Route> {
        let repository = |executor: &dyn Builder, images: Arc<dyn Images>| Repository {
            name: executor.reference("").trim_end_matches('@').into(),
            images,
            docker: self.docker.clone(),
        };
        match settings.provider {
            Provider::Buildx => {
                ensure!(
                    self.docker.is_some(),
                    "builder.provider buildx requires a local Docker daemon"
                );
                Ok(Route {
                    executor: self.assets.clone(),
                    repository: None,
                    access: self.secrets.clone(),
                })
            }
            Provider::GcpCloudBuild => {
                let config = settings
                    .gcp_cloud_build
                    .as_ref()
                    .context("builder.gcp_cloud_build is required for Cloud Build")?;
                let google = match &self.google {
                    Some(g) => g.clone(),
                    None => Google::environment(self.clock.clone())?,
                };
                let (build, images) = google.connect(config, &self.instance, self.clock.clone())?;
                Ok(Route {
                    repository: Some(repository(&build, Arc::new(images))),
                    access: build.secrets.clone(),
                    executor: Arc::new(build),
                })
            }
            Provider::GithubActions => {
                let config = settings.github_actions.as_ref().context(
                    "builder.github_actions is required for the default GitHub Actions builder",
                )?;
                ensure!(
                    !config.private || self.docker.is_some(),
                    "this consumer cannot pull private GHCR images directly"
                );
                let dir = config.credentials.clone();
                let workflow = Arc::new(Workflow {
                    config: config.clone(),
                    instance: self.instance.clone(),
                    api: self.github_api.clone(),
                    clock: self.clock.clone(),
                    credential: Arc::new(move |name| {
                        secret(&Path::new(&dir).join(name), name)?.with_context(|| {
                            format!("missing builder.github_actions credential {name}")
                        })
                    }),
                });
                workflow.validate()?;
                Ok(Route {
                    repository: Some(repository(&*workflow, Arc::new(workflow.packages()))),
                    executor: workflow,
                    access: Arc::new(Allowed(config.build_secrets.clone())),
                })
            }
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
        if let Some(launcher) = &self.docker
            && reference.contains('@')
        {
            self.image_store(reference)?;
            let cmd = Cmd::new("docker").args(["pull", "--platform", "linux/amd64", reference]);
            launcher.run(&cmd).await?.check("docker pull by digest")?;
        }
        Ok(())
    }

    async fn build(&self, request: &BuildRequest) -> Result<(String, BuildLog)> {
        self.selected_route(request.output).build(request).await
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

impl Catalog {
    fn selected_route(&self, output: Output) -> &dyn Builder {
        if output == Output::Assets {
            &*self.assets
        } else {
            &*self.active.executor
        }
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
