//! Cloud Run's jobs and their executions (Admin API v2), and the test side's
//! hold on them.
//!
//! Three methods, as documented: `jobs.run` (`POST …/jobs/{job}:run`, a
//! `RunJobRequest` whose `overrides.containerOverrides[0]` replaces the
//! container's `args` and adds its `env`; it answers a long-running
//! `Operation` whose `metadata` is the new `Execution`), `jobs.executions.get`
//! (404 for an unknown one) and `jobs.executions.list` (in pages, by
//! `nextPageToken`). An `Execution` answers `name`, `uid`, `job`,
//! `createTime`, `taskCount`, `runningCount`, `succeededCount`,
//! `failedCount`, `cancelledCount`, `completionTime` once ended, and
//! `template.containers[0].{args, env}`; as the proto3 JSON mapping does, a
//! count at 0 and an unset time are left out. An execution runs until the
//! test [`Runs::end`]s it; one the test [`Runs::delete`]s is unknown since.
//! Besides, for the contract suite's cleanup: `jobs.list` (`GET
//! …/locations/{l}/jobs`, its jobs' `name`s, one page) and `jobs.delete`
//! (the job and its executions; an `Operation` done at once, 404 for an
//! unknown job).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use sandcastle_core::{clock::Clock, clock::SystemClock, staging::rfc3339};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{Google, error};

mod api;
pub(super) use api::routes;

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

#[derive(Default)]
struct Inner {
    /// The jobs' full names.
    jobs: BTreeSet<String>,
    /// In the order they were created.
    executions: Vec<Execution>,
    pause: Option<Pause>,
    fail: Option<StatusCode>,
    page: Option<usize>,
    made: u64,
}

struct Execution {
    /// The job's full name.
    job: String,
    ran: Ran,
    uid: String,
    created: String,
    /// How it ended, and when.
    ended: Option<(End, String)>,
    /// Deleted ([`Runs::delete`]): unknown to the API.
    deleted: bool,
}

/// An execution as the test sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    /// The execution's own name, the last segment of its resource name (what
    /// its container reads as `CLOUD_RUN_EXECUTION`).
    pub name: String,
    /// Its container's arguments, the overrides'.
    pub args: Vec<String>,
    /// Its container's environment, the overrides'.
    pub env: BTreeMap<String, String>,
}

/// How an execution ends: its one task succeeded, failed or was cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Succeeded,
    Failed,
    Cancelled,
}

/// Where a run request is held: before its execution is created, or after
/// (the execution runs, its answer never comes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pause {
    Before,
    After,
}

impl Runs {
    /// Creates the job `name` (`projects/{p}/locations/{l}/jobs/{job}`).
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn job(&self, name: &str) {
        self.state.lock().unwrap().jobs.insert(name.into());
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

    /// Ends the execution `name` as `end`.
    ///
    /// # Panics
    ///
    /// When there is no such execution, or the lock is poisoned.
    pub fn end(&self, name: &str, end: End) {
        let at = rfc3339(SystemClock.now());
        let mut state = self.state.lock().unwrap();
        let execution = state.executions.iter_mut().find(|e| e.ran.name == name);
        execution
            .unwrap_or_else(|| panic!("no execution {name}"))
            .ended = Some((end, at));
        drop(state);
    }

    /// Deletes the execution `name`, as `jobs.executions.delete` does: a get
    /// of it is 404 from now on, and no list shows it. The test's view
    /// ([`Runs::executions`]) keeps it.
    ///
    /// # Panics
    ///
    /// When there is no such execution, or the lock is poisoned.
    pub fn delete(&self, name: &str) {
        let mut state = self.state.lock().unwrap();
        let execution = state.executions.iter_mut().find(|e| e.ran.name == name);
        execution
            .unwrap_or_else(|| panic!("no execution {name}"))
            .deleted = true;
        drop(state);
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
        self.state.lock().unwrap().pause = Some(pause);
        self.paused.send_replace(0);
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
        self.state.lock().unwrap().fail = Some(status);
    }

    /// Lists at most `n` executions per answer.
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
        if let Some(status) = state.fail.take() {
            return Some(error(status, "the double fails this request"));
        }
        let known = state.jobs.contains(job);
        drop(state);
        (!known).then(|| error(StatusCode::NOT_FOUND, &format!("Job {job} does not exist.")))
    }

    /// Creates an execution of `job` with the overrides' `args` and `env`, then calls
    /// the hook with it: the execution, and its resource.
    fn create(&self, job: &str, args: Vec<String>, env: BTreeMap<String, String>) -> (Ran, Value) {
        let mut state = self.state.lock().unwrap();
        let ran = state.create(job, args, env);
        let execution = state.executions.last().map(Execution::resource);
        drop(state);
        let hook = self.hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(ran.clone());
        }
        (ran, execution.unwrap_or_default())
    }

    async fn hold(&self) {
        self.paused.send_modify(|n| *n += 1);
        std::future::pending::<()>().await;
    }
}

impl Inner {
    /// A new execution of `job`, named as Cloud Run names them: the job's
    /// name, `-`, five lowercase letters or digits.
    fn create(&mut self, job: &str, args: Vec<String>, env: BTreeMap<String, String>) -> Ran {
        self.made += 1;
        // An odd constant: a bijection, so no two executions share a suffix
        // within 36^5 of them.
        let mut n = self.made.wrapping_mul(0x9E37_79B9_7F4A_7C15) % 36u64.pow(5);
        let mut suffix = String::new();
        for _ in 0..5 {
            suffix.push(char::from_digit(u32::try_from(n % 36).unwrap_or(0), 36).unwrap_or('0'));
            n /= 36;
        }
        let short = job.rsplit('/').next().unwrap_or(job);
        let ran = Ran {
            name: format!("{short}-{suffix}"),
            args,
            env,
        };
        self.executions.push(Execution {
            job: job.into(),
            ran: ran.clone(),
            uid: format!("{:08x}-0000-4000-8000-{:012x}", self.made, self.made),
            created: rfc3339(SystemClock.now()),
            ended: None,
            deleted: false,
        });
        ran
    }
}

impl Execution {
    /// Its resource, in the proto3 JSON mapping (zero counts left out).
    fn resource(&self) -> Value {
        let short = self.job.rsplit('/').next().unwrap_or(&self.job);
        let env: Vec<Value> = (self.ran.env.iter())
            .map(|(name, value)| json!({"name": name, "value": value}))
            .collect();
        let mut container = json!({"args": self.ran.args});
        if !env.is_empty() {
            container["env"] = json!(env);
        }
        let mut body = json!({
            "name": format!("{}/executions/{}", self.job, self.ran.name),
            "uid": self.uid,
            "job": short,
            "createTime": self.created,
            "taskCount": 1,
            "template": {"containers": [container]},
        });
        let count = match &self.ended {
            None => "runningCount",
            Some((End::Succeeded, _)) => "succeededCount",
            Some((End::Failed, _)) => "failedCount",
            Some((End::Cancelled, _)) => "cancelledCount",
        };
        body[count] = json!(1);
        if let Some((_, at)) = &self.ended {
            body["completionTime"] = json!(at);
        }
        body
    }
}
