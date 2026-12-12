//! Namespace remote image IDs by their registry. The consumer pulls exactly
//! this reference. A Docker host also drops its local copy at teardown.
use std::sync::Arc;

use anyhow::Context;
use async_trait::async_trait;
use sandcastle_core::providers::{Image, Images, Result};

pub(super) struct Repository {
    pub name: String,
    pub images: Arc<dyn Images>,
    pub delivery: Arc<dyn super::Delivery>,
}

#[async_trait]
impl Images for Repository {
    async fn list(&self) -> Result<Vec<Image>> {
        let mut images = self.images.list().await?;
        for image in &mut images {
            image.id = format!("{}@{}", self.name, image.id);
        }
        Ok(images)
    }

    async fn untag(&self, tag: &str) -> Result<bool> {
        self.images.untag(tag).await
    }

    async fn untag_from(&self, tag: &str, reference: &str) -> Result<bool> {
        let digest = reference
            .strip_prefix(&format!("{}@", self.name))
            .context("unexpected image repository")?;
        self.images.untag_from(tag, digest).await
    }

    async fn delete(&self, reference: &str) -> Result<()> {
        let digest = reference
            .strip_prefix(&format!("{}@", self.name))
            .context("unexpected image repository")?;
        self.delivery.discard(reference).await?;
        self.images.delete(digest).await
    }
}
