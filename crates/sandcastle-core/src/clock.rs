//! The injected clock: every timeout, interval and deadline of the product
//! reads it, so a test moves time itself instead of waiting for it.

use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use tokio::sync::watch;

#[async_trait]
pub trait Clock: Send + Sync {
    /// Time since the Unix epoch.
    fn now(&self) -> Duration;
    async fn sleep(&self, duration: Duration);
    /// A sleep raced against the answer of a request in flight: its limit.
    /// [`ManualClock`] tells the two apart, as the request of a test takes
    /// real time, in which the test must not move the clock.
    async fn limit(&self, duration: Duration) {
        self.sleep(duration).await;
    }
}

pub struct SystemClock;

#[async_trait]
impl Clock for SystemClock {
    fn now(&self) -> Duration {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

/// A clock that moves only when the test calls [`ManualClock::advance`].
pub struct ManualClock {
    now: watch::Sender<Duration>,
    /// Each pending sleep: its end, and the time it last read.
    sleepers: watch::Sender<Vec<Sleeping>>,
    ids: AtomicU64,
    /// Run by each sleep between its registration and its first read of the
    /// time: the place where a pre-empted thread lets the test move the clock.
    /// The core's unit tests only.
    #[cfg(test)]
    registered: std::sync::Mutex<Option<Hook>>,
}

#[cfg(test)]
type Hook = Box<dyn Fn(&ManualClock) + Send + Sync>;

#[derive(Debug, Clone, Copy)]
struct Sleeping {
    id: u64,
    end: Duration,
    seen: Duration,
    /// Raced against a request in flight ([`Clock::limit`]).
    limit: bool,
}

impl ManualClock {
    #[must_use]
    pub fn new(start: Duration) -> Self {
        Self {
            now: watch::Sender::new(start),
            sleepers: watch::Sender::new(Vec::new()),
            ids: AtomicU64::new(0),
            #[cfg(test)]
            registered: std::sync::Mutex::new(None),
        }
    }

    pub fn advance(&self, by: Duration) {
        self.now.send_modify(|now| *now += by);
    }

    /// Returns once every task sleeping on this clock has seen the time it
    /// shows, and at least `n` of them have not been woken yet: a test
    /// advances time only after the code under test started waiting again,
    /// and never twice before a sleeper reads the time between (a sleeper
    /// that reads the time only after the clock moved past its end would
    /// time out without ever having waited). Not while a request is in
    /// flight under its limit: it answers first. A test that made one hang
    /// waits for [`ManualClock::until_limited`].
    pub async fn until_sleeping(&self, n: usize) {
        let mut sleepers = self.sleepers.subscribe();
        let _ = sleepers
            .wait_for(|all| {
                let now = self.now();
                all.iter().all(|s| s.seen == now && !s.limit)
                    && all.iter().filter(|s| s.end > now).count() >= n
            })
            .await;
    }

    /// Returns once a request is in flight under its limit (which holds up
    /// every other of these waits) and every task
    /// sleeping on this clock has seen the time: for a test whose double
    /// said that it holds that request back.
    pub async fn until_limited(&self) {
        let mut sleepers = self.sleepers.subscribe();
        let _ = sleepers
            .wait_for(|all| {
                let now = self.now();
                all.iter().all(|s| s.seen == now) && all.iter().any(|s| s.limit && s.end > now)
            })
            .await;
    }

    /// [`ManualClock::until_limited`], every limit counted from now: what
    /// the test let move since it last advanced the time arrived.
    pub async fn until_limited_anew(&self, limit: Duration) {
        let mut sleepers = self.sleepers.subscribe();
        let _ = sleepers
            .wait_for(|all| {
                let anew = self.now() + limit;
                all.iter().any(|s| s.limit) && all.iter().all(|s| !s.limit || s.end == anew)
            })
            .await;
    }

    /// Returns once a task sleeps on this clock until no later than `within`
    /// from now: a test sees which of two intervals a loop waits out.
    pub async fn until_sleeping_within(&self, within: Duration) {
        let mut sleepers = self.sleepers.subscribe();
        let now = self.now();
        let _ = sleepers
            .wait_for(|all| {
                let in_flight = all.iter().any(|s| s.limit);
                !in_flight && all.iter().any(|s| s.end > now && s.end <= now + within)
            })
            .await;
    }

    /// Returns once a task sleeps on this clock for exactly `interval` from
    /// now: a test sees a loop wait out its interval, not a timeout of a
    /// call it makes meanwhile.
    pub async fn until_sleeping_for(&self, interval: Duration) {
        let mut sleepers = self.sleepers.subscribe();
        let now = self.now();
        let _ = sleepers
            .wait_for(|all| {
                all.iter().all(|s| !s.limit) && all.iter().any(|s| s.end == now + interval)
            })
            .await;
    }

    /// Returns once a task sleeps on this clock until later than `past` from
    /// now, every sleeper having seen the time: a loop waits out its
    /// interval, whatever it polls meanwhile, and no call's timeout is as
    /// long.
    pub async fn until_sleeping_past(&self, past: Duration) {
        let mut sleepers = self.sleepers.subscribe();
        let _ = sleepers
            .wait_for(|all| {
                let now = self.now();
                all.iter().all(|s| s.seen == now && !s.limit)
                    && all.iter().any(|s| s.end > now + past)
            })
            .await;
    }

    /// Runs `hook` in every later sleep between its registration and its
    /// first read of the time, in the sleeping task.
    ///
    /// # Panics
    ///
    /// When the lock on the hook is poisoned.
    #[cfg(test)]
    pub fn when_registered(&self, hook: impl Fn(&Self) + Send + Sync + 'static) {
        *self.registered.lock().unwrap() = Some(Box::new(hook));
    }

    fn saw(&self, id: u64, now: Duration) {
        self.sleepers.send_modify(|all| {
            if let Some(s) = all.iter_mut().find(|s| s.id == id) {
                s.seen = now;
            }
        });
    }
}

struct Sleeper<'a>(&'a watch::Sender<Vec<Sleeping>>, u64);

impl Drop for Sleeper<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|all| {
            let at = all.iter().position(|s| s.id == self.1);
            all.swap_remove(at.expect("a sleeper is registered"));
        });
    }
}

#[async_trait]
impl Clock for ManualClock {
    fn now(&self) -> Duration {
        *self.now.borrow()
    }

    async fn sleep(&self, duration: Duration) {
        self.wait(duration, false).await;
    }

    async fn limit(&self, duration: Duration) {
        self.wait(duration, true).await;
    }
}

impl ManualClock {
    async fn wait(&self, duration: Duration, limit: bool) {
        let mut now = self.now.subscribe();
        let start = *now.borrow_and_update();
        let (id, end) = (self.ids.fetch_add(1, Ordering::Relaxed), start + duration);
        let seen = start;
        self.sleepers.send_modify(|all| {
            all.push(Sleeping {
                id,
                end,
                seen,
                limit,
            });
        });
        let _sleeper = Sleeper(&self.sleepers, id);
        #[cfg(test)]
        if let Some(hook) = &*self.registered.lock().unwrap() {
            hook(self);
        }
        loop {
            let at = *now.borrow_and_update();
            self.saw(id, at);
            if at >= end || now.changed().await.is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use std::future::Future;

    use super::*;

    #[tokio::test]
    async fn a_sleeper_wakes_only_when_time_reaches_its_end() {
        let clock = Arc::new(ManualClock::new(Duration::ZERO));
        let sleeping = tokio::spawn({
            let clock = clock.clone();
            async move { clock.sleep(Duration::from_secs(10)).await }
        });
        clock.until_sleeping(1).await;
        clock.advance(Duration::from_secs(9));
        tokio::task::yield_now().await;
        assert!(!sleeping.is_finished());
        clock.advance(Duration::from_secs(1));
        sleeping.await.unwrap();
        assert_eq!(clock.now(), Duration::from_secs(10));
        assert!(clock.sleepers.borrow().is_empty());
    }

    /// The race of a sleeper pre-empted between its registration and its
    /// first read of the time, on one thread: the hook is the driver of
    /// `driven` (tests/it/common) moving the clock a second at a time while
    /// [`ManualClock::until_sleeping`] holds. Were the clock moved past the
    /// sleeper's end before it read the time, a timeout raced against an
    /// answer that is already there would win.
    #[tokio::test]
    async fn the_clock_moves_again_only_once_its_sleeper_has_seen_the_time() {
        let clock = ManualClock::new(Duration::ZERO);
        clock.when_registered(|clock| {
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            while std::pin::pin!(clock.until_sleeping(1))
                .poll(&mut cx)
                .is_ready()
            {
                clock.advance(Duration::from_secs(1));
            }
        });
        let answered = tokio::select! {
            biased;
            () = clock.sleep(Duration::from_secs(10)) => false,
            () = std::future::ready(()) => true,
        };
        assert!(answered, "timed out at {:?}", clock.now());
        assert_eq!(clock.now(), Duration::from_secs(1));
    }
}
