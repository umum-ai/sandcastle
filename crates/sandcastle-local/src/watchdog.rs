//! A hard deadline for the local converge process. It must keep running
//! even while every worker is blocked in a synchronous Store or file call.

use std::{sync::Arc, time::Duration};

use sandcastle_core::clock::Clock;
use tokio::sync::oneshot;

/// Drop this sender to disarm the watchdog after the execution ends.
/// At the deadline terminate the whole execution without unwinding the run
/// or releasing its lock. Linux kills its tools via their parent-death signal.
///
/// # Errors
///
/// When a dedicated timer or thread cannot be started.
pub fn arm(
    clock: Arc<dyn Clock>,
    deadline: Duration,
    terminate: impl FnOnce() + Send + 'static,
) -> std::io::Result<oneshot::Sender<()>> {
    let (cancel, done) = oneshot::channel();
    let timer = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    std::thread::Builder::new()
        .name("staging-timeout".into())
        .spawn(move || {
            timer.block_on(async {
                tokio::select! {
                    biased;
                    _ = done => {}
                    () = clock.sleep(deadline.saturating_sub(clock.now())) => terminate(),
                }
            });
        })?;
    Ok(cancel)
}
