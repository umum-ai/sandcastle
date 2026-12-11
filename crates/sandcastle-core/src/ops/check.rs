//! The check of an execution that the registry holds an asset bundle, asked
//! again while its fault may pass (`docs/builds.md`, "The registry's check").

use std::time::Duration;

use crate::{providers::Passing, sweep};

use super::run::Run;

/// No attempt begins once this much of a check is used up, from the
/// beginning of its first attempt.
const CHECK: Duration = Duration::from_mins(3);

/// The pause after the check's first fault; each later one is twice as long.
const FIRST_PAUSE: Duration = Duration::from_secs(5);

impl Run<'_> {
    /// Whether the registry holds the asset bundle `digest`: an answer that
    /// settles it is acted on at once, a [`Passing`] fault (one attempt's
    /// silence for [`sweep::REGISTRY_ANSWER`] is one) is asked again after
    /// [`FIRST_PAUSE`], then after ever longer pauses, until [`CHECK`] is
    /// used up. It then fails, naming the full reference and the last fault;
    /// it is never taken as absent.
    ///
    /// No attempt is sent while a reclamation holds the registry, and that
    /// wait uses up nothing. A call one interrupted counts for nothing,
    /// neither as a fault nor in time: it is made again once the registry is
    /// released.
    pub(super) async fn check_asset(&self, digest: &str) -> anyhow::Result<bool> {
        let (c, inc, guard) = (self.c, self.inc(), self.guard());
        let (mut used, mut pause, mut asked) = (Duration::ZERO, FIRST_PAUSE, 0);
        loop {
            let counter = guard.clear().await?;
            let began = c.clock.now();
            let since = || c.clock.now().saturating_sub(began);
            let answer = sweep::answered(&*c.clock, c.registry.contains(&inc, digest)).await;
            let e = match answer {
                Some(Ok(holds)) => return Ok(holds),
                Some(Err(e)) => e,
                None => Passing(format!(
                    "checking {}: the registry gave no answer within {}s",
                    c.registry.reference(&inc, digest),
                    sweep::REGISTRY_ANSWER.as_secs()
                ))
                .into(),
            };
            if guard.interrupted(counter)? {
                continue;
            }
            if !e.is::<Passing>() {
                return Err(e);
            }
            asked += 1;
            if used + since() + pause < CHECK {
                c.clock.sleep(pause).await;
                used += since();
                pause *= 2;
                // a sleep may end late
                if used < CHECK {
                    continue;
                }
            }
            return Err(e.context(format!("asked {asked} times, the last time")));
        }
    }
}
