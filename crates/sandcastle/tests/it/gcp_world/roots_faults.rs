//! Faults in the runs of the long-lived roots in the Google Cloud world: a
//! run stopped in the pause after one ([`Roots::looking`]), the clock moved
//! over the pauses with each request's time ([`Roots::timed`]), and what the
//! run did meanwhile.

use std::time::Duration;

use sandcastle_core::clock::Clock;
use sandcastle_gcp::double::{
    faults::{Asked, Fault},
    run::Ran,
};
use tokio::task::JoinHandle;

use super::roots::{Returned, Roots};

/// The first pause of a read or a call to the Store that met a fault.
pub const PAUSE: Duration = Duration::from_secs(5);
/// The seconds at which one is asked whose every answer is a fault.
pub const REPEATS: [u64; 6] = [0, 5, 15, 35, 75, 155];
/// A fault that may pass.
pub const DOWN: Fault = Fault::Status(503);

const SECOND: Duration = Duration::from_secs(1);

impl Roots {
    /// What the tools ran after the first `before` commands, in order, each
    /// as `<verb> <root>`.
    pub fn commands(&self, before: usize) -> Vec<String> {
        let ran = self.tofu().ran().into_iter().skip(before);
        ran.map(|r| format!("{} {}", r.verb, r.root())).collect()
    }

    /// How many requests `asked` came so far.
    pub fn requests(&self, asked: Asked) -> usize {
        let all = self.stand.google.faults.asked();
        all.iter().filter(|a| **a == asked).count()
    }

    /// Starts the container of `ran` up to the pause after its first look
    /// at the lock on a root's state, which meets a fault: its lease and its
    /// own record are written, and the look's next attempt leads to the
    /// questions whose that lock is.
    pub async fn looking(&self, ran: &Ran) -> JoinHandle<Returned> {
        self.stand.google.faults.meet(Asked::ToolLock, DOWN, 1);
        let container = self.start(ran);
        self.stand.clock.until_sleeping_for(PAUSE).await;
        container
    }

    /// Lets `seconds` go by, `n` tasks waiting them out: a run's own pause,
    /// the renewal of its lease.
    pub async fn seconds_of(&self, seconds: u64, n: usize) {
        for _ in 0..seconds {
            self.stand.clock.until_sleeping(n).await;
            self.stand.clock.advance(SECOND);
        }
        self.stand.clock.until_sleeping(n).await;
    }

    /// What `run` gives, a second let go by whenever `n` tasks wait it out,
    /// and at which second of it each request `asked` came.
    pub async fn timed<T>(
        &self,
        asked: Asked,
        n: usize,
        run: impl Future<Output = T>,
    ) -> (T, Vec<u64>) {
        let (clock, before) = (&*self.stand.clock, self.requests(asked));
        let began = clock.now();
        let mut at = Vec::new();
        let mut note = || {
            let now = clock.now().saturating_sub(began).as_secs();
            at.resize(self.requests(asked) - before, now);
        };
        let pauses = async {
            loop {
                clock.until_sleeping(n).await;
                note();
                clock.advance(SECOND);
            }
        };
        let done = tokio::select! {
            biased;
            done = run => done,
            () = pauses => unreachable!("it has no end"),
        };
        note();
        (done, at)
    }
}
