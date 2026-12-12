//! Cloud Build connections require no deployment adapter.
use std::sync::Arc;

use anyhow::ensure;
use sandcastle_core::{clock::Clock, config::builder::GoogleBuild, providers::Result};
use sandcastle_gcp::{
    Endpoints,
    assets::{ArtifactAssets, Tokens},
    build::CloudBuild,
    credentials::Credentials,
    images::ArtifactImages,
    secrets::SecretManager,
    storage::GcsStore,
};

#[derive(Clone)]
pub struct Google {
    pub apis: Endpoints,
    pub credentials: Arc<Credentials>,
}

impl Google {
    pub(super) fn environment(clock: Arc<dyn Clock>) -> Result<Self> {
        Ok(Self {
            apis: Endpoints::google(),
            credentials: Arc::new(Credentials::from_env(clock)?),
        })
    }

    pub(super) fn connect(
        &self,
        config: &GoogleBuild,
        instance: &str,
        clock: Arc<dyn Clock>,
    ) -> Result<(CloudBuild, ArtifactImages)> {
        let c = config;
        let segment = |v: &str| {
            !v.is_empty()
                && !v.starts_with('.')
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        };
        let prefix = format!("{}-docker.pkg.dev/{}/", c.region, c.project);
        let repo = c
            .images_repository
            .strip_prefix(&prefix)
            .filter(|id| segment(id));
        let Some(repo) = repo else {
            anyhow::bail!("builder.gcp_cloud_build.images_repository must be {prefix}<repository>")
        };
        ensure!(
            segment(&c.project)
                && segment(&c.region)
                && segment(&c.source_bucket)
                && c.builder_account
                    .split_once('@')
                    .is_some_and(|(user, domain)| segment(user) && segment(domain)),
            "invalid builder.gcp_cloud_build project, region, source_bucket or builder_account"
        );
        let credentials = &self.credentials;
        let apis = &self.apis;
        let parent = format!("projects/{}/locations/{}", c.project, c.region);
        let images = ArtifactImages {
            base: apis.artifacts.clone(),
            package: format!("{parent}/repositories/{repo}/packages/build"),
            images: c.images_repository.clone(),
            credentials: credentials.clone(),
            clock: clock.clone(),
        };
        let build = CloudBuild {
            base: apis.build.clone(),
            parent,
            images: c.images_repository.clone(),
            builder: format!(
                "projects/{}/serviceAccounts/{}",
                c.project, c.builder_account
            ),
            source: Arc::new(GcsStore::new(
                &apis.storage,
                &c.source_bucket,
                credentials.clone(),
            )),
            source_bucket: c.source_bucket.clone(),
            instance: instance.into(),
            assets: Arc::new(ArtifactAssets {
                base: apis.artifacts.clone(),
                docker: apis.docker.clone(),
                tokens: Tokens::default(),
                images: c.images_repository.clone(),
                credentials: credentials.clone(),
                clock: clock.clone(),
            }),
            secrets: Arc::new(SecretManager {
                base: apis.secrets.clone(),
                project: c.project.clone(),
                granted: Vec::new(),
                build_granted: c.build_secrets.clone(),
                credentials: credentials.clone(),
            }),
            iam: apis.iam.clone(),
            token_secret: c.build_token_secret.clone(),
            credentials: credentials.clone(),
            clock,
        };
        Ok((build, images))
    }
}
