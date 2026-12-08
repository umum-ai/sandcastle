//! The provider of the `gcp` adapter not built yet: `Jobs` (migrations).
//!
//! Each call is refused with an error naming the provider, so that
//! a staging operation on `gcp` ends naming what is not there, never hangs.

use anyhow::bail;
use async_trait::async_trait;
use sandcastle_core::providers::{JobRun, Jobs, Result};

/// Refuses every call, naming its provider: `<provider> of the gcp adapter
/// is not built yet`.
pub struct Missing;

/// The refusal of `provider`.
fn missing<T>(provider: &str) -> Result<T> {
    bail!("the {provider} of the gcp adapter is not built yet")
}

#[async_trait]
impl Jobs for Missing {
    async fn run(&self, _: &str, _: &str) -> Result<JobRun> {
        missing("Jobs (migration jobs)")
    }
}
