//! `serve` with its own background loop on the fake GitHub of a
//! [`RootsWorld`]: the test gives commands through the product's ways in,
//! ends the runs the executor's double started, and lets the clock go on by
//! seconds, never by `limits.expiry_interval`, so that no pass here is the
//! interval's. It calls no pass itself.

use std::{
    ops::{Deref, DerefMut},
    sync::Arc,
    time::Duration,
};

use sandcastle_core::{clock::Clock as _, roots::WATCH};

use crate::common::{
    root_plans::{FakePlans, RootStart},
    roots_world::{Branch, INTERVAL, PLATFORM, RootsWorld},
};

pub struct Flow {
    w: RootsWorld,
    pub plans: Arc<FakePlans>,
    serve: tokio::task::JoinHandle<()>,
    from: Duration,
}

impl Deref for Flow {
    type Target = RootsWorld;
    fn deref(&self) -> &RootsWorld {
        &self.w
    }
}

impl DerefMut for Flow {
    fn deref_mut(&mut self) -> &mut RootsWorld {
        &mut self.w
    }
}

impl Drop for Flow {
    fn drop(&mut self) {
        self.serve.abort();
    }
}

impl Flow {
    /// The world with `branches`, its first pass over and the day's drift
    /// run ended, every root clear.
    pub async fn new(branches: &[Branch<'_>]) -> Self {
        let f = Self::drifting(branches, FakePlans::new()).await;
        f.run_drift().await;
        f
    }

    /// The world with `branches`, its first pass over: the day's drift run
    /// lives, to plan on `plans`.
    pub async fn drifting(branches: &[Branch<'_>], plans: Arc<FakePlans>) -> Self {
        let w = RootsWorld::new(branches, false).await;
        let ops = w.f.ops.clone();
        let from = w.h.clock.now();
        let serve = tokio::spawn(async move { ops.background().await });
        let f = Self {
            w,
            plans,
            serve,
            from,
        };
        f.seconds(1).await;
        f
    }

    /// Lets the clock go on by `n` seconds, one at a time, the loop waiting
    /// before each and after the last: whatever passes it is told of by
    /// then are over.
    pub async fn seconds(&self, n: u64) {
        let idle = || self.h.clock.until_sleeping_past(Duration::from_mins(1));
        idle().await;
        for _ in 0..n {
            self.h.clock.advance(Duration::from_secs(1));
            assert!(
                self.h.clock.now() < self.from + INTERVAL,
                "the interval passed"
            );
            idle().await;
        }
    }

    /// Lets the loop follow the ends of runs: a few seconds.
    pub async fn follow(&self) {
        self.seconds(WATCH.as_secs() + 1).await;
    }

    /// The clock goes on to the next pass by the interval, which then runs:
    /// for what waits for it.
    pub async fn interval(&mut self) {
        self.seconds(1).await;
        self.h.clock.advance(INTERVAL);
        self.from = self.h.clock.now();
        self.seconds(1).await;
    }

    /// How many requests the passes made of the control repository.
    pub fn passes(&self) -> usize {
        let seen = self.seen.lock().unwrap();
        let control = "/repos/demo/control/";
        (seen.iter())
            .filter(|s| s.path.starts_with(control))
            .count()
    }

    /// The last root run started.
    pub fn plan_start(&self) -> RootStart {
        self.h
            .executor
            .roots
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .clone()
    }

    /// The last apply run started.
    pub fn apply_start(&self) -> RootStart {
        let applies = self.h.executor.applies.lock().unwrap();
        applies.last().unwrap().clone()
    }

    /// Runs the last root run started to its end, and follows it.
    pub async fn run_plan(&self) -> String {
        let start = self.plan_start();
        let run = self.f.root_run(&self.h, &start, PLATFORM, &self.plans);
        let set = run.run(&start.run).await.unwrap().expect("its plan set");
        self.h.executor.kill(&start.id);
        self.follow().await;
        set
    }

    /// Runs each root run started and not over to its end, and follows
    /// them.
    pub async fn run_plans(&self) {
        let starts = self.h.executor.roots.lock().unwrap().clone();
        for start in starts.iter().filter(|s| self.h.executor.lives(&s.id)) {
            let run = self.f.root_run(&self.h, start, PLATFORM, &self.plans);
            run.run(&start.run).await.unwrap().expect("its plan set");
            self.h.executor.kill(&start.id);
        }
        self.follow().await;
    }

    /// Runs the last apply run started to its end, and follows it.
    pub async fn run_apply(&self) {
        self.end_apply().await;
        self.follow().await;
    }

    /// Runs the last apply run started to its end, no pass after it yet.
    pub async fn end_apply(&self) {
        let start = self.apply_start();
        let run = self.f.root_run(&self.h, &start, PLATFORM, &self.plans);
        assert!(run.apply(&start.run).await.unwrap());
        self.h.executor.kill(&start.id);
    }

    /// Runs the last drift run started to its end, and follows it: its id.
    pub async fn run_drift(&self) -> String {
        let start = (self.h.executor.drifts.lock().unwrap().last().unwrap()).clone();
        let run = self.f.drift_run(&self.h, &start, &self.plans);
        assert!(run.run(&start.run).await.unwrap());
        self.h.executor.kill(&start.id);
        self.follow().await;
        start.run
    }

    /// Runs the last apply run started until it wrote its first root's
    /// outcome, and leaves it there, alive.
    pub async fn stop_between_roots(&self) -> Stopped {
        let start = self.apply_start();
        let (reached, release) = self.h.faults.hold("between-root-applies");
        let run = self.f.root_run(&self.h, &start, PLATFORM, &self.plans);
        let running = tokio::spawn(async move {
            run.apply(&start.run).await.unwrap();
        });
        reached.await.unwrap();
        Stopped { running, release }
    }

    /// Lets the last apply run started go on to its end, and follows it.
    pub async fn go_on(&self, Stopped { running, release }: Stopped) {
        release.send(()).unwrap();
        running.await.unwrap();
        self.h.executor.kill(&self.apply_start().id);
        self.follow().await;
    }

    /// Kills the last apply run started, stopped between its roots, no pass
    /// after it yet.
    pub async fn kill_apply(&self, Stopped { running, .. }: Stopped) {
        running.abort();
        assert!(running.await.unwrap_err().is_cancelled());
        self.h.executor.kill(&self.apply_start().id);
    }
}

/// An apply run held between two of its roots.
pub struct Stopped {
    running: tokio::task::JoinHandle<()>,
    release: tokio::sync::oneshot::Sender<()>,
}
