//! Cloud Run's jobs and their executions (Admin API v2), and the test side's
//! hold on them.
//!
//! As documented: `jobs.get` (a `Job`: `name`, `uid`, `labels`, `creator`,
//! `createTime`, `etag`, `generation`, `template.taskCount`, and once it ran
//! `latestCreatedExecution` and `executionCount`); `jobs.run` (`POST
//! …/jobs/{job}:run`, a `RunJobRequest` whose `overrides.containerOverrides[0]`
//! replaces the container's `args` and adds its `env`. The optional
//! `overrides.timeout` replaces the job template timeout. It answers a
//! long-running `Operation` whose `metadata` is the new `Execution`, and
//! gives the job a new `etag`, its `uid`, labels and `generation` kept). The
//! request's `etag` is documented as a guard and is none: Cloud Run ignored
//! one no longer current and one that never was (2026-12-10,
//! `contract_stale_etag` in `engineering/contracts.md#the-contract-tests`), and so does the double.
//! Further as documented:
//! `jobs.executions.get` (404 for an unknown one), `jobs.executions.list`
//! (in pages, by `nextPageToken`, as its tasks' list), `jobs.executions.cancel` (`POST
//! …/executions/{e}:cancel`: its running tasks end cancelled, and once
//! complete its `Completed` condition has `executionReason: CANCELLED`,
//! whatever its tasks' counts) and
//! `jobs.executions.tasks.list` (each task's `index` and, once it ended,
//! its `lastAttemptResult`: a `status` whose `code` is not 0 when it failed,
//! `exitCode` when its container exited with one). An `Execution` answers
//! `name`, `uid`, `job`, `createTime`, `startTime`, `template.timeout`, `taskCount`, `runningCount`,
//! `succeededCount`, `failedCount`, `cancelledCount`, `completionTime` once
//! every task ended (on the clock given by [`Runs::clock`]), `conditions`
//! once cancelled, `logUri`, and `template.containers[0].{args, env}`; as
//! the proto3 JSON mapping does, a count at 0 and an unset time are left
//! out. A task runs until the test ends it ([`Runs::end`],
//! [`Runs::end_task`]); an execution the test [`Runs::delete`]s is unknown
//! since. Besides, for the contract suite's cleanup and the remnants:
//! `jobs.list` (`GET …/locations/{l}/jobs`, its jobs in pages) and
//! `jobs.delete` (the job and its executions; an `Operation` done at once,
//! 404 for an unknown job, `409 ABORTED` for an `etag` not the job's).

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use sandcastle_core::clock::Clock;
use tokio::sync::watch;

use super::{Google, error};

mod api;
mod model;
pub(super) use api::routes;
use model::{Inner, Job};

/// The double's jobs and executions.
#[derive(Default)]
pub struct Runs {
    state: Mutex<Inner>,
    /// How many run requests are held at a pause since the last
    /// [`Runs::pause_runs`].
    paused: watch::Sender<usize>,
    hook: Mutex<Option<Hook>>,
}

type Hook = Arc<dyn Fn(Ran) + Send + Sync>;

/// An execution as the test sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    /// The execution's own name, the last segment of its resource name (what
    /// its container reads as `CLOUD_RUN_EXECUTION`).
    pub name: String,
    /// Its job's full name.
    pub job: String,
    /// Its container's arguments, the overrides'.
    pub args: Vec<String>,
    /// Its container's environment, the overrides'.
    pub env: BTreeMap<String, String>,
    /// Task timeout fixed by the execution's override or its job template.
    pub timeout: Duration,
}

/// How a task ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Succeeded,
    /// Failed, its container giving no exit code (a timeout, a crash).
    Failed,
    /// Failed, its container exiting with this code.
    Exited(i32),
    Cancelled,
}

/// Where a run request is held, or how its answer is lost.
///
/// Before its execution is created, or after (the execution runs, its
/// answer never comes); or its connection breaks
/// with no answer, its execution `created` or not, and the next `then`
/// requests of this API are answered 503.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pause {
    Before,
    After,
    Lost { created: bool, then: u32 },
}

impl Runs {
    /// Creates the job `name` (`projects/{p}/locations/{l}/jobs/{job}`) of
    /// one task, with no label.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn job(&self, name: &str) {
        self.labelled_job(name, &[], "", Duration::ZERO, 1);
    }

    /// Creates the job `name` as [`Runs::job`] does, its callers invokers of
    /// it alone: a run request with overrides, whatever they hold, is
    /// answered 403.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn invoked_job(&self, name: &str) {
        self.job(name);
        self.state.lock().unwrap().invoked.insert(name.into());
    }

    /// Makes the job `name` with `labels` and `tasks` tasks per execution,
    /// as `creator` at `at` since the epoch, or replaces it (its executions
    /// kept): its new `uid`.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn labelled_job(
        &self,
        name: &str,
        labels: &[(&str, &str)],
        creator: &str,
        at: Duration,
        tasks: usize,
    ) -> String {
        let labels = labels.iter().map(|(k, v)| ((*k).into(), (*v).into()));
        let mut state = self.state.lock().unwrap();
        let job = Job::new(&mut state.made, labels.collect(), creator, at, tasks);
        let uid = job.uid.clone();
        state.jobs.insert(name.into(), job);
        uid
    }

    /// Gives the job `name` the labels `labels` in place of its own, as an
    /// update of it does: its `uid` kept, a new `etag`. Its `generation` is
    /// kept too: no document says that a change of labels moves it.
    ///
    /// # Panics
    ///
    /// When there is no such job, or the lock is poisoned.
    pub fn relabel(&self, name: &str, labels: &[(&str, &str)]) {
        let labels = labels.iter().map(|(k, v)| ((*k).into(), (*v).into()));
        self.update(name, |job| job.labels = labels.collect());
    }

    /// Updates the template of the job `name`: its `uid` and labels kept, a
    /// new `generation` and `etag`.
    ///
    /// # Panics
    ///
    /// When there is no such job, or the lock is poisoned.
    pub fn change(&self, name: &str) {
        self.update(name, |job| job.generation += 1);
    }

    /// Set the task timeout in seconds for future executions.
    ///
    /// # Panics
    ///
    /// When there is no such job, or the lock is poisoned.
    pub fn timeout(&self, name: &str, seconds: u64) {
        self.update(name, |job| {
            job.generation += 1;
            job.timeout = seconds;
        });
    }

    fn update(&self, name: &str, change: impl FnOnce(&mut Job)) {
        let mut state = self.state.lock().unwrap();
        state.made += 1;
        let etag = format!("\"j{}\"", state.made);
        let job = state.jobs.get_mut(name);
        let job = job.unwrap_or_else(|| panic!("no job {name}"));
        change(job);
        job.etag = etag;
        drop(state);
    }

    /// Deletes the job `name` and its executions, if it is there.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn drop_job(&self, name: &str) {
        let mut state = self.state.lock().unwrap();
        state.jobs.remove(name);
        state.executions.retain(|e| e.job != name);
    }

    /// Each job's full name and `uid`.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn jobs(&self) -> BTreeMap<String, String> {
        let state = self.state.lock().unwrap();
        let all = state.jobs.iter().map(|(n, j)| (n.clone(), j.uid.clone()));
        let all = all.collect();
        drop(state);
        all
    }

    /// Does `change` once the next run request of the job `name` is accepted,
    /// right before its execution is created: another writer between a
    /// client's last read of the job and its start.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn before_run(&self, name: &str, change: impl FnOnce(&Self) + Send + 'static) {
        self.state.lock().unwrap().before = Some((name.into(), Box::new(change)));
    }

    /// Every execution, in the order they were created.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn executions(&self) -> Vec<Ran> {
        let state = self.state.lock().unwrap();
        state.executions.iter().map(|e| e.ran.clone()).collect()
    }

    /// Ends every running task of the execution `name` as `end`.
    ///
    /// # Panics
    ///
    /// When there is no such execution, or the lock is poisoned.
    pub fn end(&self, name: &str, end: End) {
        let mut state = self.state.lock().unwrap();
        let now = state.now();
        state.execution(name).end_running(end, now);
    }

    /// Cancels the execution `name` as `jobs.executions.cancel` does: its
    /// running tasks end cancelled, and it completes cancelled.
    ///
    /// # Panics
    ///
    /// When there is no such execution, or the lock is poisoned.
    pub fn cancel(&self, name: &str) {
        let mut state = self.state.lock().unwrap();
        let now = state.now();
        state.execution(name).cancel(now);
    }

    /// Makes and ends executions on `clock` (else the system's).
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn clock(&self, clock: Arc<dyn Clock>) {
        self.state.lock().unwrap().clock = Some(clock);
    }

    /// Ends the task `index` of the execution `name` as `end`.
    ///
    /// # Panics
    ///
    /// When there is no such execution or task, or the lock is poisoned.
    pub fn end_task(&self, name: &str, index: usize, end: End) {
        let mut state = self.state.lock().unwrap();
        let now = state.now();
        state.execution(name).end_task(index, end, now);
    }

    /// Whether the execution `name` has a task still running.
    ///
    /// # Panics
    ///
    /// When there is no such execution, or the lock is poisoned.
    pub fn running(&self, name: &str) -> bool {
        self.state.lock().unwrap().execution(name).ended.is_none()
    }

    /// Deletes the execution `name`, as `jobs.executions.delete` does: a get
    /// of it is 404 from now on, and no list shows it. The test's view
    /// ([`Runs::executions`]) keeps it.
    ///
    /// # Panics
    ///
    /// When there is no such execution, or the lock is poisoned.
    pub fn delete(&self, name: &str) {
        self.state.lock().unwrap().execution(name).deleted = true;
    }

    /// Calls `hook` with each execution once it is created, before the run
    /// request is answered (or held [`Pause::After`]), on the double's
    /// task: a hook that runs the execution spawns it.
    ///
    /// # Panics
    ///
    /// When the lock on the hook is poisoned.
    pub fn on_run(&self, hook: impl Fn(Ran) + Send + Sync + 'static) {
        *self.hook.lock().unwrap() = Some(Arc::new(hook));
    }

    /// Holds the next run request at `pause`, forever: the test kills its
    /// launcher there by aborting the launcher's task.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn pause_runs(&self, pause: Pause) {
        self.state.lock().unwrap().pause = Some((pause, None));
        self.paused.send_replace(0);
    }

    /// Holds the next run request of the job `job` (its full name) at
    /// `pause`, forever, as [`Runs::pause_runs`] does, or loses its answer.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn pause_runs_of(&self, job: &str, pause: Pause) {
        self.state.lock().unwrap().pause = Some((pause, Some(job.into())));
        self.paused.send_replace(0);
    }

    /// Creates the execution of the last run request lost with none created
    /// ([`Pause::Lost`]): Cloud Run took it late. The hook is not called.
    ///
    /// # Panics
    ///
    /// When no such request was lost, or the lock is poisoned.
    pub fn land(&self) -> Ran {
        let mut state = self.state.lock().unwrap();
        let lost = state.lost.take().expect("a run request lost");
        state.create(&lost.job, lost.args, lost.env, lost.timeout)
    }

    /// Returns once a run request is held at the pause of the last
    /// [`Runs::pause_runs`].
    pub async fn paused(&self) {
        let mut paused = self.paused.subscribe();
        let _ = paused.wait_for(|n| *n > 0).await;
    }

    /// Answers the next request of this API, whichever method, with
    /// `status` and an error body.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn fail_runs(&self, status: StatusCode) {
        self.state.lock().unwrap().fail = Some((status, 1));
    }

    /// Lists at most `n` executions, tasks or jobs per answer.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn page(&self, n: usize) {
        self.state.lock().unwrap().page = Some(n);
    }

    /// The failure set for this request, taken; else whether `job` exists.
    fn admit(&self, headers: &HeaderMap, google: &Google, job: &str) -> Option<Response> {
        if !google.authorized(headers) {
            return Some(error(StatusCode::UNAUTHORIZED, "Invalid Credentials"));
        }
        let mut state = self.state.lock().unwrap();
        if let Some((status, n)) = state.fail.take() {
            state.fail = (n > 1).then(|| (status, n - 1));
            return Some(error(status, "the double fails this request"));
        }
        let known = state.jobs.contains_key(job);
        drop(state);
        (!known).then(|| error(StatusCode::NOT_FOUND, &format!("Job {job} does not exist.")))
    }

    /// Calls the hook with `ran`.
    fn ran(&self, ran: &Ran) {
        let hook = self.hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(ran.clone());
        }
    }

    async fn hold(&self) {
        self.paused.send_modify(|n| *n += 1);
        std::future::pending::<()>().await;
    }
}
