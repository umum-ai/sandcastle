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
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use sandcastle_core::{clock::Clock, clock::SystemClock, staging::rfc3339};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{Google, Shared, error};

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

    /// Creates an execution of `job` from `request`'s overrides, then calls
    /// the hook with it: the execution, and its resource.
    fn create(&self, job: &str, request: RunJobRequest) -> (Ran, Value) {
        let container = request.overrides.container_overrides.into_iter().next();
        let container = container.unwrap_or_default();
        let env = container.env.into_iter().map(|v| (v.name, v.value));
        let mut state = self.state.lock().unwrap();
        let ran = state.create(job, container.args, env.collect());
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

pub(super) fn routes() -> Router<Arc<Google>> {
    const JOB: &str = "/v2/projects/{project}/locations/{location}/jobs/{job}";
    Router::new()
        .route(
            "/v2/projects/{project}/locations/{location}/jobs",
            get(jobs),
        )
        .route(JOB, post(run).delete(delete_job))
        .route(&format!("{JOB}/executions"), get(list))
        .route(&format!("{JOB}/executions/{{execution}}"), get(execution))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RunJobRequest {
    overrides: Overrides,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Overrides {
    container_overrides: Vec<ContainerOverride>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ContainerOverride {
    args: Vec<String>,
    env: Vec<EnvVar>,
}

#[derive(Deserialize)]
struct EnvVar {
    name: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listing {
    page_token: Option<String>,
}

fn job_name(project: &str, location: &str, job: &str) -> String {
    format!("projects/{project}/locations/{location}/jobs/{job}")
}

/// `jobs.run`: the path's last segment is `{job}:run`.
async fn run(
    State(google): Shared,
    Path((project, location, segment)): Path<(String, String, String)>,
    headers: HeaderMap,
    Json(request): Json<RunJobRequest>,
) -> Response {
    let Some(job) = segment.strip_suffix(":run") else {
        return error(StatusCode::NOT_FOUND, "no such method");
    };
    let job = job_name(&project, &location, job);
    if let Some(refused) = google.run.admit(&headers, &google, &job) {
        return refused;
    }
    let pause = google.run.state.lock().unwrap().pause.take();
    if pause == Some(Pause::Before) {
        google.run.hold().await;
    }
    let (ran, mut metadata) = google.run.create(&job, request);
    if pause == Some(Pause::After) {
        google.run.hold().await;
    }
    metadata["@type"] = json!("type.googleapis.com/google.cloud.run.v2.Execution");
    let operation = format!(
        "projects/{project}/locations/{location}/operations/{}",
        ran.name
    );
    Json(json!({"name": operation, "metadata": metadata})).into_response()
}

/// `jobs.executions.get`.
async fn execution(
    State(google): Shared,
    Path((project, location, job, name)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let job = job_name(&project, &location, &job);
    if let Some(refused) = google.run.admit(&headers, &google, &job) {
        return refused;
    }
    let state = google.run.state.lock().unwrap();
    let found =
        (state.executions.iter()).find(|e| e.job == job && e.ran.name == name && !e.deleted);
    let found = found.map(Execution::resource);
    drop(state);
    found.map_or_else(
        || {
            error(
                StatusCode::NOT_FOUND,
                &format!("Execution {name} does not exist."),
            )
        },
        |execution| Json(execution).into_response(),
    )
}

/// `jobs.executions.list`: a page ends at the double's page size, its
/// `nextPageToken` the offset of the next (opaque to the client).
async fn list(
    State(google): Shared,
    Path((project, location, job)): Path<(String, String, String)>,
    Query(q): Query<Listing>,
    headers: HeaderMap,
) -> Response {
    let job = job_name(&project, &location, &job);
    if let Some(refused) = google.run.admit(&headers, &google, &job) {
        return refused;
    }
    let from: usize = q.page_token.and_then(|t| t.parse().ok()).unwrap_or(0);
    let state = google.run.state.lock().unwrap();
    let page = state.page.unwrap_or(usize::MAX);
    let all: Vec<&Execution> = (state.executions.iter())
        .filter(|e| e.job == job && !e.deleted)
        .collect();
    let items: Vec<Value> = (all.iter().skip(from).take(page))
        .map(|e| e.resource())
        .collect();
    let next = (all.len() > from.saturating_add(page)).then(|| (from + page).to_string());
    drop(state);
    let mut body = json!({});
    if !items.is_empty() {
        body["executions"] = json!(items);
    }
    if let Some(next) = next {
        body["nextPageToken"] = json!(next);
    }
    Json(body).into_response()
}

/// `jobs.list`: every job of the location, in one page.
async fn jobs(
    State(google): Shared,
    Path((project, location)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let parent = format!("projects/{project}/locations/{location}/jobs/");
    let state = google.run.state.lock().unwrap();
    let jobs: Vec<Value> = (state.jobs.iter())
        .filter(|j| j.starts_with(&parent))
        .map(|j| json!({ "name": j }))
        .collect();
    drop(state);
    Json(json!({ "jobs": jobs })).into_response()
}

/// `jobs.delete`: the job and its executions, an `Operation` done at once.
async fn delete_job(
    State(google): Shared,
    Path((project, location, job)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let job = job_name(&project, &location, &job);
    let mut state = google.run.state.lock().unwrap();
    if !state.jobs.remove(&job) {
        return error(StatusCode::NOT_FOUND, "Resource not found");
    }
    state.executions.retain(|e| e.job != job);
    state.made += 1;
    let name = format!(
        "projects/{project}/locations/{location}/operations/delete-{}",
        state.made
    );
    drop(state);
    Json(json!({ "name": name, "done": true, "response": { "name": job } })).into_response()
}
