//! The injected clock: every timeout, interval and deadline of the product
//! reads it, so a test moves time itself instead of waiting for it.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::sync::watch;

#[async_trait]
pub trait Clock: Send + Sync {
    /// Time since the Unix epoch.
    fn now(&self) -> Duration;
    async fn sleep(&self, duration: Duration);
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
    /// The end of each pending sleep.
    sleepers: watch::Sender<Vec<Duration>>,
}

impl ManualClock {
    pub fn new(start: Duration) -> Self {
        Self {
            now: watch::Sender::new(start),
            sleepers: watch::Sender::new(Vec::new()),
        }
    }

    pub fn advance(&self, by: Duration) {
        self.now.send_modify(|now| *now += by);
    }

    /// Returns once at least `n` tasks sleep on this clock and have not been
    /// woken yet, so that a test advances time only after the code under test
    /// started waiting again.
    pub async fn until_sleeping(&self, n: usize) {
        let mut sleepers = self.sleepers.subscribe();
        let _ = sleepers
            .wait_for(|ends| ends.iter().filter(|end| **end > self.now()).count() >= n)
            .await;
    }

    /// Returns once a task sleeps on this clock until no later than `within`
    /// from now: a test sees which of two intervals a loop waits out.
    pub async fn until_sleeping_within(&self, within: Duration) {
        let mut sleepers = self.sleepers.subscribe();
        let now = self.now();
        let _ = sleepers
            .wait_for(|ends| ends.iter().any(|end| *end > now && *end <= now + within))
            .await;
    }
}

struct Sleeper<'a>(&'a watch::Sender<Vec<Duration>>, Duration);

impl Drop for Sleeper<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|ends| {
            let at = ends.iter().position(|end| *end == self.1);
            ends.swap_remove(at.expect("a sleeper is registered"));
        });
    }
}

#[async_trait]
impl Clock for ManualClock {
    fn now(&self) -> Duration {
        *self.now.borrow()
    }

    async fn sleep(&self, duration: Duration) {
        let mut now = self.now.subscribe();
        let until = *now.borrow() + duration;
        self.sleepers.send_modify(|ends| ends.push(until));
        let _sleeper = Sleeper(&self.sleepers, until);
        let _ = now.wait_for(|now| *now >= until).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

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
}
