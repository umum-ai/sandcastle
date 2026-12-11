//! The outside reads of a run, asked again after a fault that may pass
//! (`engineering/staging.md#retrying-external-reads`).
//!
//! Only what runs inside [`reading`] (one execution of a staging,
//! `Converge::run`, or of the roots, `RootRun` and `DriftExecution`) asks
//! again and counts silence: the adapters are shared with the passes, the
//! admissions and the remover, and outside it [`read`], [`download`] and
//! [`heard`] make the one request and wait for it as long as it takes.
//!
//! A run that nothing starts again is in [`bearing`] too: what its Store did
//! not do is asked again by the same pauses and the same time ([`stored`]).

use std::{
    future::ready,
    ops::ControlFlow::{self, Break, Continue},
    sync::Arc,
    time::Duration,
};

use anyhow::Context;

use crate::{
    clock::Clock,
    providers::{Passing, Result},
    store::StoreError,
};

/// How long a request may give nothing new, neither the beginning of its
/// answer nor a further piece of its body.
pub const SILENCE: Duration = Duration::from_secs(20);

/// No attempt begins once this much of a read is used up.
const WHOLE: Duration = Duration::from_mins(3);

/// The pause after a read's first fault; each later one is twice as long.
const FIRST_PAUSE: Duration = Duration::from_secs(5);

tokio::task_local! {
    /// The clock of the run this task is in.
    static RUN: Arc<dyn Clock>;
    /// Set in a run that waits the faults of its Store out.
    static BEARS: ();
    /// Whether this attempt of a read repeats an earlier one.
    static REPEATED: bool;
}

/// Runs `run`, a run of a staging or of the roots: the reads made in it are asked again and
/// their silence counted, on `clock`. Not those of a task it spawns.
pub async fn reading<F: Future>(clock: Arc<dyn Clock>, run: F) -> F::Output {
    RUN.scope(clock, run).await
}

/// Runs `run` as [`reading`] does, a run no pass starts again: a fault of its
/// Store it waits out ([`stored`]).
pub async fn bearing<F: Future>(clock: Arc<dyn Clock>, run: F) -> F::Output {
    BEARS.scope((), reading(clock, run)).await
}

/// What the Store answers to `what`, asked again while it faults, in a run
/// that waits its faults out ([`bearing`]); one attempt elsewhere.
///
/// A fault does not prove that nothing was written: `attempt` finds its own
/// write when it is made again.
///
/// # Errors
///
/// The attempt's: a conflict at once, a fault once its repeats are used up,
/// then naming `what` and how often it was asked.
pub async fn stored<T: Send, F: Future<Output = std::result::Result<T, StoreError>> + Send>(
    what: &str,
    attempt: impl Fn() -> F + Send + Sync,
) -> std::result::Result<T, StoreError> {
    let at_once = || ready(Ok(Continue(())));
    stored_on(what, at_once, |()| async { attempt().await.map(Some) }).await
}

/// [`stored`] of a call made on what `before` tells, asked anew before each
/// attempt: an answer from before a pause is worth nothing. `Continue` with
/// what the call is made on; `Break` where there is nothing more to ask.
/// `attempt` gives `None` when another write came first: `before` is asked
/// again at once.
///
/// What `before` asks has repeats and a time of its own, which are not the
/// call's.
///
/// # Errors
///
/// Those of `before`, else as [`stored`].
pub(crate) async fn stored_on<P, T, B, W>(
    what: &str,
    before: impl Fn() -> B,
    attempt: impl Fn(P) -> W,
) -> std::result::Result<T, StoreError>
where
    B: Future<Output = std::result::Result<ControlFlow<T, P>, StoreError>>,
    W: Future<Output = std::result::Result<Option<T>, StoreError>>,
{
    let bears = BEARS.try_with(|()| ()).is_ok();
    let clock = RUN.try_with(Arc::clone).ok().filter(|_| bears);
    let mut repeats = Repeats::default();
    loop {
        let on = match before().await? {
            Continue(on) => on,
            Break(end) => return Ok(end),
        };
        let began = clock.as_ref().map(|clock| clock.now());
        let e = match attempt(on).await {
            Ok(Some(done)) => return Ok(done),
            Ok(None) => continue,
            Err(e) => e,
        };
        let (Some(clock), Some(began), StoreError::Io(_)) = (&clock, began, &e) else {
            return Err(e);
        };
        let fault = e.into();
        if !repeats.again(&**clock, began).await {
            return Err(StoreError::Io(repeats.over(what, &fault).to_string()));
        }
    }
}

/// Whether this is a run ([`reading`]), whose reads are repeated.
#[must_use]
pub fn in_run() -> bool {
    RUN.try_with(|_| ()).is_ok()
}

/// Whether this attempt of a read follows a fault of an earlier one: what
/// that one was sent with (a token still valid) goes with this one too.
#[must_use]
pub fn repeated() -> bool {
    REPEATED.try_with(|repeated| *repeated).unwrap_or(false)
}

/// The next thing a read's request gives: a [`Passing`] fault once
/// [`SILENCE`] passed without it.
///
/// That is the beginning of its answer, or a further piece of its body.
/// Each piece is awaited by a call of its own, so a download that keeps
/// coming is never cut. Never around a request that changes something
/// outside.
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
/// while its fault is [`Passing`].
///
/// [`Repeats`] says how often; any other answer is acted on at once.
/// `attempt` makes one request, or those that only make sense together; it
/// never holds one that changes something outside.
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

/// [`read`] that repeats nothing after `end` on the run's clock either.
///
/// # Errors
///
/// As [`read`].
pub async fn read_until<T, F: Future<Output = Result<T>>>(
    what: &str,
    end: Duration,
    attempt: impl Fn() -> F,
) -> Result<T> {
    let repeats = Repeats {
        end: Some(end),
        ..Repeats::default()
    };
    asked(what, repeats, attempt).await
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
        let e = match repeats.attempt(attempt()).await {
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
    /// No attempt begins after it, if given.
    end: Option<Duration>,
}

impl Default for Repeats {
    fn default() -> Self {
        Self {
            from_fault: false,
            used: Duration::ZERO,
            pause: FIRST_PAUSE,
            asked: 0,
            end: None,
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

    /// What `attempt` gives, the read's next, told whether it repeats one
    /// ([`repeated`]).
    pub(crate) async fn attempt<F: Future>(&self, attempt: F) -> F::Output {
        REPEATED.scope(self.asked > 0, attempt).await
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
        let ended = |at| self.end.is_some_and(|end| at > end);
        if self.used + since() + self.pause >= WHOLE || ended(clock.now() + self.pause) {
            return false;
        }
        clock.sleep(self.pause).await;
        self.used += since();
        self.pause *= 2;
        // a sleep may end late
        self.used < WHOLE && self.end.is_none_or(|end| clock.now() <= end)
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::clock::ManualClock;

    /// The end of `read`, the clock moved a second on whenever it sleeps.
    async fn driven<T>(clock: &ManualClock, read: impl Future<Output = T>) -> T {
        let mut read = std::pin::pin!(read);
        loop {
            tokio::select! {
                biased;
                end = &mut read => return end,
                () = clock.until_sleeping(1) => clock.advance(Duration::from_secs(1)),
            }
        }
    }

    /// When each attempt of a read that never succeeds began, its first
    /// taking `takes` seconds, and its error.
    async fn failing(by_download: bool, takes: u64) -> (Vec<u64>, anyhow::Error) {
        let clock = Arc::new(ManualClock::new(Duration::ZERO));
        let began = Mutex::new(Vec::new());
        let attempt = || async {
            began.lock().unwrap().push(clock.now().as_secs());
            if began.lock().unwrap().len() == 1 {
                clock.sleep(Duration::from_secs(takes)).await;
            }
            Err::<(), _>(Passing("answered 503".into()).into())
        };
        let read = async {
            if by_download {
                download("reading x", attempt).await
            } else {
                read("reading x", attempt).await
            }
        };
        let end = driven(&clock, reading(clock.clone(), read)).await;
        (began.into_inner().unwrap(), end.unwrap_err())
    }

    #[tokio::test]
    async fn a_fault_is_asked_again_at_growing_pauses_for_three_minutes() {
        let (began, e) = failing(false, 0).await;
        assert_eq!(began, [0, 5, 15, 35, 75, 155]);
        let said = "reading x: asked 6 times, the last time: answered 503";
        assert_eq!(format!("{e:#}"), said);
        assert!(!e.is::<Passing>(), "used up");
        // the time of a long attempt is the read's, but not a download's
        assert_eq!(failing(false, 170).await.0, [0, 175]);
        let (began, _) = failing(true, 600).await;
        assert_eq!(began, [0, 605, 615, 635, 675, 755]);
    }

    #[tokio::test]
    async fn a_settled_error_and_a_read_outside_a_run_are_one_attempt() {
        let clock = Arc::new(ManualClock::new(Duration::ZERO));
        let asked = Mutex::new(0);
        let meets = |e: fn() -> anyhow::Error| {
            *asked.lock().unwrap() += 1;
            async move { Err::<(), _>(e()) }
        };
        let settled = read("x", || meets(|| anyhow::anyhow!("answered 404")));
        let e = reading(clock.clone(), settled).await.unwrap_err();
        assert_eq!(
            (format!("{e:#}"), *asked.lock().unwrap()),
            ("x: answered 404".into(), 1)
        );
        let e = read("x", || meets(|| Passing("answered 503".into()).into())).await;
        let e = format!("{:#}", e.unwrap_err());
        assert_eq!((e, *asked.lock().unwrap()), ("x: answered 503".into(), 2));
    }

    #[tokio::test]
    async fn only_a_run_nothing_starts_again_waits_its_store_out() {
        let clock = Arc::new(ManualClock::new(Duration::ZERO));
        let asked = Mutex::new(Vec::new());
        let down = || async {
            asked.lock().unwrap().push(clock.now().as_secs());
            Err::<(), _>(StoreError::Io("down".into()))
        };
        let e = reading(clock.clone(), stored("writing x", down)).await;
        assert_eq!(e.unwrap_err().to_string(), "store: down");
        let e = driven(&clock, bearing(clock.clone(), stored("writing x", down))).await;
        let said = "store: writing x: asked 6 times, the last time: store: down";
        assert_eq!(e.unwrap_err().to_string(), said);
        assert_eq!(*asked.lock().unwrap(), [0, 0, 5, 15, 35, 75, 155]);
        let conflict = || async { Err::<(), _>(StoreError::Conflict("x".into())) };
        let e = bearing(clock.clone(), stored("writing x", conflict)).await;
        assert!(matches!(e, Err(StoreError::Conflict(_))));
    }

    #[tokio::test]
    async fn twenty_seconds_without_a_piece_are_a_fault_of_a_run_alone() {
        let clock = Arc::new(ManualClock::new(Duration::ZERO));
        let silent = async {
            let silent = heard(std::future::pending::<()>());
            tokio::select! {
                biased;
                () = async { clock.until_limited().await; clock.advance(SILENCE); std::future::pending().await } => unreachable!(),
                end = silent => end.unwrap_err().to_string(),
            }
        };
        assert_eq!(reading(clock.clone(), silent).await, "nothing came for 20s");
        let hour = heard(clock.sleep(Duration::from_hours(1)));
        driven(&clock, hour).await.unwrap();
    }
}
