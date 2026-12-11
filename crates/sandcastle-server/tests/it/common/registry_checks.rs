//! The reads of one kind the registry double is asked (the presence checks,
//! the tags, the pulls): what each meets, and when each began and ended.

#![allow(
    dead_code,
    reason = "only the server's tests script the checks; the CLI's tests, which include this file, do not"
)]

use std::{collections::VecDeque, sync::Mutex, time::Duration};

use sandcastle_core::{
    clock::{Clock, ManualClock},
    providers::{Passing, refused},
};

/// What a read meets instead of its answer, as `registry:3` (or a release
/// source) behind a network gives it.
#[derive(Clone, Copy, Debug)]
pub enum Fault {
    /// Answered with this status.
    Status(u16),
    /// Nothing listens at its address.
    Refused,
    /// The connection breaks with no answer.
    Reset,
    /// No answer, ever.
    Silent,
}

impl Fault {
    /// The error of the read `at` that met it; none ever comes of
    /// [`Fault::Silent`].
    pub async fn met(self, at: &str) -> anyhow::Error {
        match self {
            Self::Status(s) => refused(s, format!("{at}: answered {s}")),
            Self::Refused => unanswered(at, "Connection refused (os error 111)"),
            Self::Reset => unanswered(at, "connection reset by peer"),
            Self::Silent => std::future::pending().await,
        }
    }
}

#[derive(Default)]
pub struct Checks {
    next: Mutex<VecDeque<Fault>>,
    always: Mutex<Option<Fault>>,
    /// When each began, and when it was answered or dropped.
    seen: Mutex<Vec<(Duration, Option<Duration>)>>,
}

/// One read under way; its drop is its end.
pub struct Check<'a>(&'a Checks, &'a ManualClock, usize);

impl Drop for Check<'_> {
    fn drop(&mut self) {
        self.0.seen.lock().unwrap()[self.2].1 = Some(self.1.now());
    }
}

impl Checks {
    /// The next ones meet `faults`, one each; those after them as usual.
    pub fn meet(&self, faults: &[Fault]) {
        self.next.lock().unwrap().extend(faults);
    }

    /// Each from now on meets `fault`, once those scripted are over.
    pub fn always(&self, fault: Fault) {
        *self.always.lock().unwrap() = Some(fault);
    }

    /// How many began so far.
    pub fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    /// When those from the `n`th on began and ended, in seconds since
    /// the beginning of that one.
    pub fn times(&self, n: usize) -> Vec<(u64, u64)> {
        let seen = self.seen.lock().unwrap()[n..].to_vec();
        let since = |at: Duration| at.checked_sub(seen[0].0).unwrap().as_secs();
        let times = seen.iter().map(|(b, e)| (since(*b), since(e.unwrap())));
        times.collect()
    }

    /// One that begins now.
    pub fn begin<'a>(&'a self, clock: &'a ManualClock) -> Check<'a> {
        let mut seen = self.seen.lock().unwrap();
        seen.push((clock.now(), None));
        Check(self, clock, seen.len() - 1)
    }

    /// What the one that just came meets, `at` naming it and the registry.
    pub async fn fault(&self, at: &str) -> anyhow::Result<()> {
        let next = self.next.lock().unwrap().pop_front();
        let fault = next.or_else(|| *self.always.lock().unwrap());
        match fault {
            None => Ok(()),
            Some(fault) => Err(fault.met(at).await),
        }
    }
}

/// A read that ended without an answer, as the adapter tells the core.
pub fn unanswered(at: &str, why: &str) -> anyhow::Error {
    Passing(format!("{at}: error sending request: {why}")).into()
}
