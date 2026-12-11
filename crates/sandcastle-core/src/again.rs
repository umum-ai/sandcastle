//! The outside reads of a staging's run, asked again after a fault that may
//! pass (`docs/builds.md`, "The reads of a run").
//!
//! Only what runs inside [`reading`] (one execution of a staging,
//! `Converge::run`) asks again and counts silence: the adapters are shared
//! with the passes, the admissions, the remover and the runs of long-lived
//! roots, and outside it [`read`], [`download`] and [`heard`] make the one
//! request and wait for it as long as it takes.

use std::{sync::Arc, time::Duration};

use anyhow::Context;

use crate::{
    clock::Clock,
    providers::{Passing, Result},
};

/// How long a request may give nothing new, neither the beginning of its
/// answer nor a further piece of its body.
pub const SILENCE: Duration = Duration::from_secs(20);

/// No attempt begins once this much of a read is used up.
const WHOLE: Duration = Duration::from_mins(3);

/// The pause after a read's first fault; each later one is twice as long.
const FIRST_PAUSE: Duration = Duration::from_secs(5);

tokio::task_local! {
    /// The clock of the staging's run this task is in.
    static RUN: Arc<dyn Clock>;
}

/// Runs `run`, a staging's run: the reads made in it are asked again and
/// their silence counted, on `clock`. Not those of a task it spawns.
pub async fn reading<F: Future>(clock: Arc<dyn Clock>, run: F) -> F::Output {
    RUN.scope(clock, run).await
}

/// The next thing a read's request gives (the beginning of its answer, or a
/// further piece of its body): a [`Passing`] fault once [`SILENCE`] passed
/// without it. Each piece is awaited by a call of its own, so a download
/// that keeps coming is never cut. Never around a request that changes
/// something outside.
///
/// # Errors
///
/// When nothing came for [`SILENCE`].
pub async fn heard<T>(next: impl Future<Output = T>) -> std::result::Result<T, Passing> {
    let Ok(clock) = RUN.try_with(Arc::clone) else {
        return Ok(next.await);
    };
    tokio::select! {
        biased;
        next = next => Ok(next),
        () = clock.limit(SILENCE) => Err(Passing(format!(
            "nothing came for {}s",
            SILENCE.as_secs()
        ))),
    }
}

/// The answer of the read `what` (`reading the build b-1`), asked again
/// while its fault is [`Passing`], as [`Repeats`] says; any other answer is
/// acted on at once. `attempt` makes one request, or those that only make
/// sense together; it never holds one that changes something outside.
///
/// # Errors
///
/// The attempt's, naming `what`, when no repeat can mend it; else, the repeats used up, one
/// naming `what`, how often it was asked and the last fault.
pub async fn read<T, F: Future<Output = Result<T>>>(
    what: &str,
    attempt: impl Fn() -> F,
) -> Result<T> {
    asked(what, Repeats::default(), attempt).await
}

/// [`read`] of a download, whose time counts from its first fault: until
/// then it may take as long as it keeps coming.
///
/// # Errors
///
/// As [`read`].
pub async fn download<T, F: Future<Output = Result<T>>>(
    what: &str,
    attempt: impl Fn() -> F,
) -> Result<T> {
    asked(what, Repeats::download(), attempt).await
}

async fn asked<T, F: Future<Output = Result<T>>>(
    what: &str,
    mut repeats: Repeats,
    attempt: impl Fn() -> F,
) -> Result<T> {
    let Ok(clock) = RUN.try_with(Arc::clone) else {
        return attempt().await.with_context(|| what.to_owned());
    };
    loop {
        let began = clock.now();
        let e = match attempt().await {
            Err(e) if e.is::<Passing>() => e,
            settled => return settled.with_context(|| what.to_owned()),
        };
        if !repeats.again(&*clock, began).await {
            return Err(repeats.over(what, &e));
        }
    }
}

/// How often one read was asked, and how much of its time is used up: the
/// first repeat [`FIRST_PAUSE`] after the fault, each later one after a
/// pause twice as long, and none once [`WHOLE`] is used up, counted from
/// the beginning of the first attempt (a download: from its first fault).
pub(crate) struct Repeats {
    from_fault: bool,
    used: Duration,
    pause: Duration,
    asked: u32,
}

impl Default for Repeats {
    fn default() -> Self {
        Self {
            from_fault: false,
            used: Duration::ZERO,
            pause: FIRST_PAUSE,
            asked: 0,
        }
    }
}

impl Repeats {
    pub(crate) fn download() -> Self {
        Self {
            from_fault: true,
            ..Self::default()
        }
    }

    /// Counts the fault of the attempt begun at `began` and waits out the
    /// pause: `false` when no attempt may begin any more. Time between two
    /// attempts that is not told here (a reclamation's) is not counted.
    pub(crate) async fn again(&mut self, clock: &dyn Clock, began: Duration) -> bool {
        self.asked += 1;
        let began = if self.from_fault && self.asked == 1 {
            clock.now()
        } else {
            began
        };
        let since = || clock.now().saturating_sub(began);
        if self.used + since() + self.pause >= WHOLE {
            return false;
        }
        clock.sleep(self.pause).await;
        self.used += since();
        self.pause *= 2;
        // a sleep may end late
        self.used < WHOLE
    }

    /// The error of the read `what` whose repeats are used up, `last` the
    /// last fault. No [`Passing`] any more: nothing asks it again.
    pub(crate) fn over(&self, what: &str, last: &anyhow::Error) -> anyhow::Error {
        anyhow::anyhow!(
            "{what}: asked {} times, the last time: {last:#}",
            self.asked
        )
    }
}
