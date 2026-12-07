//! The providers of the `gcp` adapter not built yet (roadmap 46's next epics).
//!
//! Each call is refused with an error naming the provider, so that
//! a staging operation on `gcp` ends naming what is not there, never hangs.

use std::path::Path;

use anyhow::bail;
use async_trait::async_trait;
use sandcastle_core::providers::{
    Attempt, BuildLog, BuildRequest, Builder, Collected, Executor, Image, Images, JobRun, Jobs,
    Labelled, Launch, Recorder, Registry, Remnants, Result, Scan, StateBackend, StateLock, Took,
};

/// Refuses every call, naming its provider: `<provider> of the gcp adapter
/// is not built yet`.
pub struct Missing;

/// The refusal of `provider`.
fn missing<T>(provider: &str) -> Result<T> {
    bail!("the {provider} of the gcp adapter is not built yet")
}

#[async_trait]
impl Executor for Missing {
    async fn start(&self, _: &str, _: u64, _: &str, _: &[String]) -> Result<String> {
        missing("Executor (Cloud Run job executions)")
    }
    async fn alive(&self, _: &str) -> Result<bool> {
        missing("Executor (Cloud Run job executions)")
    }
    async fn launched(&self, _: &str) -> Result<Launch> {
        missing("Executor (Cloud Run job executions)")
    }
}

#[async_trait]
impl Builder for Missing {
    async fn build(&self, _: &BuildRequest) -> Result<(String, BuildLog)> {
        missing("Builder (Cloud Build)")
    }
    async fn find(&self, _: &str) -> Result<Attempt> {
        missing("Builder (Cloud Build)")
    }
    async fn version(&self) -> Result<String> {
        missing("Builder (Cloud Build)")
    }
    fn tag(&self, attempt: &str) -> String {
        attempt.into()
    }
}

#[async_trait]
impl StateBackend for Missing {
    async fn lock(&self, _: &str) -> Result<Option<StateLock>> {
        missing("StateBackend (gcs)")
    }
    async fn take(&self, _: &str, _: &str) -> Result<Took> {
        missing("StateBackend (gcs)")
    }
    async fn release(&self, _: &str, _: u64) -> Result<bool> {
        missing("StateBackend (gcs)")
    }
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
impl Remnants for Missing {
    async fn containers(&self, _: &str) -> Result<Vec<Labelled>> {
        missing("Remnants (labelled Cloud Run services)")
    }
}

#[async_trait]
impl Jobs for Missing {
    async fn run(&self, _: &str, _: &str) -> Result<JobRun> {
        missing("Jobs (migration jobs)")
    }
}
