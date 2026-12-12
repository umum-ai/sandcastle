//! The deployment's image needs. The publisher keeps ownership in its
//! original repository even when the consumer also keeps a local copy.
use std::sync::Arc;

use async_trait::async_trait;
use sandcastle_core::{
    process::{Cmd, Launcher},
    providers::Result,
};

#[async_trait]
pub trait Delivery: Send + Sync {
    /// # Errors
    ///
    /// Reject publication locations this target cannot consume.
    fn check(&self, repository: &str, private: bool) -> Result<()>;
    async fn prepare(&self, reference: &str) -> Result<()>;
    async fn discard(&self, reference: &str) -> Result<()>;
}

/// A managed runtime that pulls directly from Artifact Registry or public GHCR.
pub struct Direct;

#[async_trait]
impl Delivery for Direct {
    fn check(&self, repository: &str, private: bool) -> Result<()> {
        anyhow::ensure!(
            (!private && repository.starts_with("ghcr.io/"))
                || repository
                    .split('/')
                    .next()
                    .is_some_and(|host| host.ends_with("-docker.pkg.dev")),
            "this consumer requires Artifact Registry or public GHCR"
        );
        Ok(())
    }

    async fn prepare(&self, _: &str) -> Result<()> {
        Ok(())
    }
    async fn discard(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

/// Docker verifies the manifest and layers on pull. Authentication uses
/// the host's own credential helpers, never workflow or Google API tokens.
pub struct DockerPull(pub Arc<dyn Launcher>);

#[async_trait]
impl Delivery for DockerPull {
    fn check(&self, _: &str, _: bool) -> Result<()> {
        Ok(())
    }

    async fn prepare(&self, reference: &str) -> Result<()> {
        let cmd = Cmd::new("docker").args(["pull", "--platform", "linux/amd64", reference]);
        sandcastle_core::again::read("pulling the pinned image", || async {
            let result = self.0.run(&cmd).await?;
            if result.success() {
                return Ok(());
            }
            if [
                "429",
                "500",
                "502",
                "503",
                "504",
                "timeout",
                "connection reset",
            ]
            .iter()
            .any(|status| result.stderr.contains(status))
            {
                return Err(sandcastle_core::providers::Passing(
                    "temporary Docker pull failure".into(),
                )
                .into());
            }
            anyhow::bail!(
                "Docker could not pull {reference} for linux/amd64, check registry access"
            )
        })
        .await
    }

    async fn discard(&self, reference: &str) -> Result<()> {
        let cmd = Cmd::new("docker").args(["image", "rm", reference]);
        let result = self.0.run(&cmd).await?;
        if !result.stderr.contains("No such image") {
            result.check("removing local image by digest")?;
        }
        Ok(())
    }
}
