//! Cloud Build's builds (v1): to come with the builder.

use std::sync::Arc;

use axum::Router;

use super::Google;

/// The double's builds.
#[derive(Default)]
pub struct Builds;

pub(super) fn routes() -> Router<Arc<Google>> {
    Router::new()
}
