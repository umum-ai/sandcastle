//! What an execution does on the stand, as the run double creates it: one
//! of a migration job what [`Migrations`] says; one of the converge job, by
//! its first argument, `converge` (the staging's
//! execution, told by [`Ended`]) or `remove` (the remover, told by
//! [`Removed`]); one of the roots job the run of its arguments
//! ([`Stand::root_container`], told with what it returned); one of the
//! reconcile job the passes of `sandcastle reconcile`, a process of its own. The first two run on settings whose secret area is empty and in the
//! stand's world, stopping at the points `Stand::faults` arms. The test
//! cancels one ([`Stand::cancel`]) or loses it ([`Stand::lose`]): its run
//! stops where it is, as Cloud Run's would.

use std::sync::{Arc, Mutex, Weak};

use sandcastle::gcp::Execution;
use sandcastle_core::{clock::Clock, ops::LEASE_LIVENESS, staging::ResultBlock};
use sandcastle_gcp::{
    double::run::{End, Ran},
    executor::{REPOS_VAR, TOKEN_VAR},
};

use super::{JOB, RECONCILE_JOB, Stand, roots::ROOTS_JOB};

/// What an execution of the converge, the roots or the reconcile job does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runs {
    /// Runs what its arguments say (`converge` or `remove`; a run of the
    /// roots), or the passes of `sandcastle reconcile`, then ends as it did.
    Converge,
    /// Ends failed at once, as a crashed container.
    Die,
    /// Runs and never ends, doing nothing.
    Idle,
}

/// What an execution of a migration job (any other job) does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Migrations {
    /// Logs hello's migration's lines and succeeds at once.
    Succeed,
    /// Runs until the test ends it.
    Hold,
    /// Is deleted with its job before its run request is answered.
    Vanish,
}

/// The lines hello's migration logs ([`Migrations::Succeed`]).
pub const MIGRATED: [&str; 2] = [
    "hello migrate: applied 001_create_greetings",
    "hello migrate: done, 1 migration applied",
];

/// An execution that ran `converge`: its name and what converge returned.
pub struct Ended {
    pub execution: String,
    pub result: Result<ResultBlock, String>,
}

/// An execution that ran `remove`: its name and its lines.
pub struct Removed {
    pub execution: String,
    pub lines: Result<Vec<String>, String>,
}

/// What the stand's execution `ran` does (see [`Runs`]): called by the run
/// double as the execution is created.
pub fn execution(stand: &Weak<Stand>, ran: Ran) {
    let Some(stand) = stand.upgrade() else { return };
    if ![JOB, ROOTS_JOB, RECONCILE_JOB].contains(&ran.job.as_str()) {
        let _ = stand.migrated_tell.send(ran.clone());
        let migrations = *stand.migrations.lock().unwrap();
        match migrations {
            Migrations::Succeed => {
                let job = ran.job.rsplit('/').next().unwrap();
                for line in MIGRATED {
                    (stand.google.logging).line(job, &ran.name, line, stand.clock.now());
                }
                stand.google.run.end(&ran.name, End::Succeeded);
            }
            Migrations::Hold => {}
            Migrations::Vanish => stand.google.run.drop_job(&ran.job),
        }
        return;
    }
    let runs = *stand.runs.lock().unwrap();
    match runs {
        Runs::Idle => {}
        Runs::Die => stand.google.run.end(&ran.name, End::Failed),
        Runs::Converge if ran.job == RECONCILE_JOB => {
            let (name, tasks) = (ran.name.clone(), stand.tasks.clone());
            // held until the run is recorded: a cancel never misses it
            let mut tasks = tasks.lock().unwrap();
            let task = tokio::spawn(async move {
                let (_, passed) = stand.reconcile_container().await;
                stand.ended(&ran.name, ended(passed.is_ok()));
            });
            tasks.insert(name, task);
        }
        Runs::Converge if ran.job == ROOTS_JOB => {
            let (name, tasks) = (ran.name.clone(), stand.tasks.clone());
            // held until the run is recorded: a cancel never misses it
            let mut tasks = tasks.lock().unwrap();
            let task = tokio::spawn(async move {
                let returned = stand.root_container(&ran).await;
                stand.ended(&ran.name, ended(returned.is_ok()));
                let _ = stand.rooted_tell.send((ran, returned));
            });
            tasks.insert(name, task);
        }
        Runs::Converge if ran.args[0] == "remove" => {
            let (name, tasks) = (ran.name.clone(), stand.tasks.clone());
            // held until the run is recorded: a cancel never misses it
            let mut tasks = tasks.lock().unwrap();
            let task = tokio::spawn(async move {
                let (settings, world) = (stand.execution_settings(), stand.execution_world());
                let lines = sandcastle::gcp::remove(settings, &world, ran.name.clone());
                let lines = lines.await.map_err(|e| format!("{e:#}"));
                stand.google.run.end(&ran.name, ended(lines.is_ok()));
                let _ = stand.removed_tell.send(Removed {
                    execution: ran.name,
                    lines,
                });
            });
            tasks.insert(name, task);
        }
        Runs::Converge => {
            let (id, tasks) = (ran.name.clone(), stand.tasks.clone());
            // held until the run is recorded: a cancel never misses it
            let mut tasks = tasks.lock().unwrap();
            let task = tokio::spawn(async move {
                let result = stand.container(&ran).await;
                stand.google.run.end(&ran.name, ended(result.is_ok()));
                let _ = stand.tell.send(Ended {
                    execution: ran.name,
                    result,
                });
            });
            tasks.insert(id, task);
        }
    }
}

const fn ended(ok: bool) -> End {
    if ok { End::Succeeded } else { End::Failed }
}

impl Stand {
    /// Reports the end of the execution `name`.
    fn ended(&self, name: &str, end: End) {
        self.google.run.end(name, end);
        self.ended_one.notify_waiters();
    }

    /// The container of an execution of the reconcile job: `sandcastle
    /// reconcile` with `serve`'s secrets. Its lines, and how it ended.
    pub async fn reconcile_container(&self) -> (Vec<String>, Result<(), String>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let said = lines.clone();
        let ops = self.start().reconciler().unwrap();
        let ops = ops.saying(Arc::new(move |line| {
            said.lock().unwrap().push(line.to_owned());
        }));
        let passed = sandcastle_server::passes(&ops).await;
        let lines = std::mem::take(&mut *lines.lock().unwrap());
        (lines, passed)
    }

    /// Returns once no execution of `jobs` runs: each launches what follows
    /// it before it ends.
    pub async fn settled(&self, jobs: &[&str]) {
        let google = &self.google.run;
        loop {
            let one = self.ended_one.notified();
            let seen = google.executions();
            let runs = |e: &Ran| jobs.contains(&e.job.as_str()) && google.running(&e.name);
            if seen.iter().any(runs) {
                one.await;
            } else if google.executions().len() == seen.len() {
                // else the last of them made another before it ended
                return;
            }
        }
    }

    /// The next execution of a migration job, once created.
    pub async fn migration(&self) -> Ran {
        self.migrated.lock().await.recv().await.unwrap()
    }

    /// Cancels the execution `name` (`executions.cancel`): its run stops
    /// where it is, and it ends cancelled.
    pub async fn cancel(&self, name: &str) {
        self.stop(name).await;
        self.google.run.end(name, End::Cancelled);
    }

    /// Loses the execution `name`: its run stops where it is, and Cloud Run
    /// no longer knows it (deleted).
    pub async fn lose(&self, name: &str) {
        self.stop(name).await;
        self.google.run.delete(name);
    }

    /// Stops the run of `name` and waits until it stopped: nothing of it
    /// (a renewal of its lease) runs after; then the clock passes the
    /// lease's liveness window, as its renewals stopped.
    async fn stop(&self, name: &str) {
        self.freeze(name).await;
        self.clock.advance(LEASE_LIVENESS);
    }

    /// Stops the run of `name` where it is and waits until it stopped, the
    /// clock left where it is; Cloud Run's report of it unchanged.
    pub async fn freeze(&self, name: &str) {
        let task = self.tasks.lock().unwrap().remove(name);
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
    }

    /// Runs the container of the converge execution `ran` with its own
    /// arguments and environment, whatever Cloud Run reports of it (a late
    /// container of an execution it reported cancelled): what `converge`
    /// returned.
    pub async fn container(&self, ran: &Ran) -> Result<ResultBlock, String> {
        let arg = |name: &str| {
            let at = ran.args.iter().position(|a| a == name).unwrap();
            ran.args[at + 1].clone()
        };
        let (name, seq) = (arg("--name"), arg("--seq").parse().unwrap());
        let execution = Execution {
            id: ran.name.clone(),
            soft_timeout: std::time::Duration::from_millis(
                arg("--soft-timeout-ms").parse().unwrap(),
            ),
            token: ran.env.get(TOKEN_VAR).cloned(),
            repos: ran.env.get(REPOS_VAR).map_or_else(Vec::new, |r| {
                r.split_whitespace().map(str::to_owned).collect()
            }),
            launch: arg("--launch"),
        };
        let (settings, world) = (self.execution_settings(), self.execution_world());
        let result = sandcastle::gcp::converge(settings, &world, execution, &name, seq);
        result.await.map_err(|e| format!("{e:#}"))
    }
}
