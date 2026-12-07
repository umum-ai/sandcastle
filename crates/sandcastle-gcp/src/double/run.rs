//! Cloud Run's jobs and their executions (Admin API v2): to come with the executor.

use std::sync::Arc;

use axum::Router;

use super::Google;

/// The double's runs.
#[derive(Default)]
pub struct Runs;

pub(super) fn routes() -> Router<Arc<Google>> {
    Router::new()
}
