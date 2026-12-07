//! The providers of the `gcp` adapter not built yet (roadmap 47's next
//! epics): `Images` and the `Registry` (Artifact Registry), and `Jobs`.
//!
//! Each call is refused with an error naming the provider, so that
//! a staging operation on `gcp` ends naming what is not there, never hangs.

use std::path::Path;

use anyhow::bail;
use async_trait::async_trait;
use sandcastle_core::providers::{
    Collected, Image, Images, JobRun, Jobs, Recorder, Registry, Result, Scan,
};

/// Refuses every call, naming its provider: `<provider> of the gcp adapter
/// is not built yet`.
pub struct Missing;

/// The refusal of `provider`.
fn missing<T>(provider: &str) -> Result<T> {
    bail!("the {provider} of the gcp adapter is not built yet")
}

#[async_trait]
impl Images for Missing {
    async fn list(&self) -> Result<Vec<Image>> {
        missing("Images (Artifact Registry)")
    }
    async fn untag(&self, _: &str) -> Result<bool> {
        missing("Images (Artifact Registry)")
    }
}

#[async_trait]
impl Registry for Missing {
    async fn push(&self, _: &str, _: &Path, _: &str, _: &Recorder<'_>) -> Result<String> {
        missing("Registry (Artifact Registry)")
    }
    async fn find(&self, _: &str, _: &str) -> Result<Option<String>> {
        missing("Registry (Artifact Registry)")
    }
    async fn pull(&self, _: &str, _: &str, _: &Path) -> Result<()> {
        missing("Registry (Artifact Registry)")
    }
    async fn delete(&self, _: &str, _: &str) -> Result<()> {
        missing("Registry (Artifact Registry)")
    }
    async fn delete_blob(&self, _: &str, _: &str) -> Result<()> {
        missing("Registry (Artifact Registry)")
    }
    async fn contains(&self, _: &str, _: &str) -> Result<bool> {
        missing("Registry (Artifact Registry)")
    }
    fn reference(&self, inc: &str, digest: &str) -> String {
        format!("{inc}@{digest}")
    }
    async fn eligible(&self, _: &[String]) -> Result<Scan> {
        missing("Registry (Artifact Registry)")
    }
    async fn free(&self, _: &[String], _: &Collected<'_>) -> Result<Scan> {
        missing("Registry (Artifact Registry)")
    }
}

#[async_trait]
impl Jobs for Missing {
    async fn run(&self, _: &str, _: &str) -> Result<JobRun> {
        missing("Jobs (migration jobs)")
    }
}
