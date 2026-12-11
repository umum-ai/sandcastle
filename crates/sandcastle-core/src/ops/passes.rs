//! The passes due at once where `serve` runs no loop (gcp): each way in
//! launches one in an execution of its own, as the end of a run of the
//! roots does, and what comes due inside a pass is done by its execution.

use std::{
    pin::pin,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use crate::{clock::Clock, providers::Passes, roots::LAG};

use super::Ops;

/// How long the launch of a pass is waited for, on the injected clock.
pub const LAUNCH_ANSWER: Duration = Duration::from_secs(5);

/// How long after its start the execution of a pass begins another one, on
/// the injected clock: half the reconcile job's timeout.
pub const PASSES: Duration = Duration::from_secs(90);

/// Launches a pass, waiting [`LAUNCH_ANSWER`] at most.
///
/// A launch that fails, or is not answered in time, is a line on stderr and
/// no error: the scheduled pass does what this one would have done.
pub async fn launch_pass(passes: &dyn Passes, clock: &dyn Clock) {
    let failed = tokio::select! {
        launched = passes.launch() => launched.err().map(|e| format!("{e:#}")),
        () = clock.sleep(LAUNCH_ANSWER) => Some(format!("no answer within {LAUNCH_ANSWER:?}")),
    };
    if let Some(why) = failed {
        eprintln!("launching a pass: {why}: what is due waits for the scheduled one");
    }
}

impl Ops {
    /// The same, its passes due at once launched by `passes` where no
    /// background loop runs them.
    #[must_use]
    pub fn with_passes(self, passes: Arc<dyn Passes>) -> Self {
        Self {
            passes: Some(passes),
            ..self
        }
    }

    /// Whether a pass is due at once: told so once, by the first that asks.
    /// One asks at a time: a notice given to one that asked just before it
    /// is kept only once that one is gone, and another would miss it.
    fn due(&self) -> bool {
        static ASKING: Mutex<()> = Mutex::new(());
        let _one = ASKING.lock().unwrap_or_else(PoisonError::into_inner);
        pin!(self.merge_due.notified()).as_mut().enable()
    }

    /// Launches the pass due at once, if one is ([`launch_pass`]): after a
    /// request did its work and before its answer leaves. Requests that
    /// overlap may share a launch, which then begins after each wrote.
    pub async fn launch_due(&self) {
        if let Some(passes) = &self.passes
            && self.due()
        {
            launch_pass(&**passes, &*self.clock).await;
        }
    }

    /// Whether the execution of `sandcastle reconcile` begun at `began`
    /// runs another pass now, its last one over and the replies posted.
    ///
    /// It does, where passes are launched, when one is due at once, or,
    /// [`LAG`] later, while GitHub computes a test merge. Past [`PASSES`] it
    /// runs none, and launches the one due.
    pub async fn goes_on(&self, began: Duration) -> bool {
        let Some(passes) = &self.passes else {
            return false;
        };
        let room = self.clock.now() < began + PASSES;
        if self.due() {
            if !room {
                launch_pass(&**passes, &*self.clock).await;
            }
            return room;
        }
        let again = room && self.lags();
        if again {
            self.clock.sleep(LAG).await;
        }
        again
    }
}
