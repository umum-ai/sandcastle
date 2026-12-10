//! The passes launched at once, where `serve` runs no loop: by a request of
//! `serve` that made one due, and by a run of the roots at its end.

use std::sync::Arc;

use axum::{
    extract::{Request, State},
    middleware::Next,
    response::Response,
};
use sandcastle_core::{
    config::Settings,
    ops::{Ops, launch_pass},
    roots::{Run, led},
};

use super::World;

/// The layer of `serve`'s router: the request, then the launch of the pass
/// it made due, before its answer leaves: Cloud Run takes the CPU away
/// after it.
pub async fn launching(State(ops): State<Arc<Ops>>, request: Request, next: Next) -> Response {
    let answer = next.run(request).await;
    ops.launch_due().await;
    answer
}

/// Launches a pass after the container of the execution `me` ran the run
/// `id` of the roots, its outcome or its failure past.
///
/// Only when it held the run's lease: a container that started too late
/// changed nothing.
///
/// # Errors
///
/// When the settings have no `cloud.gcp`, or the run's record cannot be
/// read.
pub async fn after_run(
    settings: &Settings,
    world: &World,
    run: Run,
    id: &str,
    me: &str,
) -> anyhow::Result<()> {
    let gcp = settings.gcp()?;
    let store = world.bucket(&gcp.store_bucket);
    if led(&*store, run, id, me)? {
        launch_pass(&world.executor(gcp, store, None), &*world.clock).await;
    }
    Ok(())
}
