//! Cloud Run's services (Admin API v2), as the remnants list them: to come with the remnants.

use std::sync::Arc;

use axum::Router;

use super::Google;

/// The double's services.
#[derive(Default)]
pub struct Services;

pub(super) fn routes() -> Router<Arc<Google>> {
    Router::new()
}
