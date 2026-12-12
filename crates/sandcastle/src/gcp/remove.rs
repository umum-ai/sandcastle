//! `remove` on the `gcp` adapter: the remover, one execution of the
//! converge job that a reconciler pass launched when it found a removal
//! owed. It runs as the deployer without a source repository token. For
//! outstanding Actions builds it can read the workflow credential.
//! It reads `config/current` and writes `sweep/`, `builds/` and
//! `bundles/`, and deletes images and asset bundles, all within that
//! identity's grant.

use super::World;
use sandcastle_core::{config::Limits, config::Settings, control, sweep};

/// The removals of the remover execution `execution` on `settings` in
/// `world`: the whole sweep, removing; its lines.
///
/// # Errors
///
/// When the settings have no `cloud.gcp`, or the Store fails to read the
/// approved config or to list what the sweep goes over.
pub async fn remove(
    settings: Settings,
    world: &World,
    execution: String,
) -> anyhow::Result<Vec<String>> {
    let gcp = settings.gcp()?;
    let store = world.bucket(&gcp.store_bucket);
    let limits = match control::current(&*store)? {
        Some((_, current)) => current.config()?.limits,
        None => Limits::default(),
    };
    let now = world.clock.now();
    let sweeper = sweep::Sweeper {
        store: &*store,
        images: &world.images(gcp),
        registry: &world.assets(gcp),
        builder: &world.builder(gcp, &settings.github.url),
        executor: &world.executor(gcp, store.clone(), None),
        me: &execution,
        faults: &world.faults,
        clock: &*world.clock,
        now,
        grace: limits.ttl * 2,
        interval: limits.expiry_interval,
        removes: true,
    };
    let mut done = Vec::new();
    sweep::sweep(&sweeper, &mut done).await?;
    Ok(done)
}
