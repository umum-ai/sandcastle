//! The HTTP side of the double's Cloud Run jobs: its routes and methods.

use std::{sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Pause, model::Execution};
use crate::double::{Google, Shared, error, faults::Asked};

pub(in crate::double) fn routes() -> Router<Arc<Google>> {
    const JOB: &str = "/v2/projects/{project}/locations/{location}/jobs/{job}";
    const EXECUTION: &str =
        "/v2/projects/{project}/locations/{location}/jobs/{job}/executions/{execution}";
    Router::new()
        .route(
            "/v2/projects/{project}/locations/{location}/jobs",
            get(jobs),
        )
        .route(JOB, get(job).post(run).delete(delete_job))
        .route(&format!("{JOB}/executions"), get(list))
        .route(EXECUTION, get(execution).post(cancel))
        .route(&format!("{EXECUTION}/tasks"), get(tasks))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RunJobRequest {
    overrides: Option<Overrides>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Overrides {
    container_overrides: Vec<ContainerOverride>,
    timeout: Option<String>,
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

#[derive(Deserialize)]
struct Deleting {
    etag: Option<String>,
}

fn job_name(project: &str, location: &str, job: &str) -> String {
    format!("projects/{project}/locations/{location}/jobs/{job}")
}

/// A page of `all` from the offset `token`, at most `page` long: its items
/// under `field`, and the offset of the next as its `nextPageToken`.
fn paged(field: &str, all: Vec<Value>, token: Option<String>, page: Option<usize>) -> Value {
    let from: usize = token.and_then(|t| t.parse().ok()).unwrap_or(0);
    let page = page.unwrap_or(usize::MAX);
    let next = (all.len() > from.saturating_add(page)).then(|| (from + page).to_string());
    let items: Vec<Value> = all.into_iter().skip(from).take(page).collect();
    let mut body = json!({});
    if !items.is_empty() {
        body[field] = json!(items);
    }
    if let Some(next) = next {
        body["nextPageToken"] = json!(next);
    }
    body
}

/// `jobs.get`.
async fn job(
    State(google): Shared,
    Path((project, location, job)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Some(met) = google.faults.answer(Asked::Job).await {
        return met;
    }
    let job = job_name(&project, &location, &job);
    if let Some(refused) = google.run.admit(&headers, &google, &job) {
        return refused;
    }
    let state = google.run.state.lock().unwrap();
    let found = state.jobs.get(&job).map(|j| j.resource(&job));
    drop(state);
    found.map_or_else(
        || error(StatusCode::NOT_FOUND, &format!("Job {job} does not exist.")),
        |found| Json(found).into_response(),
    )
}

/// Breaks the connection of the request being served: no answer comes. Not a
/// panic: nothing is printed.
fn broken() -> ! {
    std::panic::resume_unwind(Box::new("the double breaks the connection"))
}

/// `jobs.run`: the path's last segment is `{job}:run`. The request's `etag`
/// is not read, as Cloud Run ignores it: the job runs as it stands.
async fn run(
    State(google): Shared,
    Path((project, location, segment)): Path<(String, String, String)>,
    headers: HeaderMap,
    Json(request): Json<RunJobRequest>,
) -> Response {
    let Some(job) = segment.strip_suffix(":run") else {
        return error(StatusCode::NOT_FOUND, "no such method");
    };
    if let Some(met) = google.faults.answer(Asked::RunJob).await {
        return met;
    }
    let job = job_name(&project, &location, job);
    if let Some(refused) = google.run.admit(&headers, &google, &job) {
        return refused;
    }
    let pause = {
        let mut state = google.run.state.lock().unwrap();
        if request.overrides.is_some() && state.invoked.contains(&job) {
            return error(
                StatusCode::FORBIDDEN,
                &format!("Permission 'run.jobs.runWithOverrides' denied on resource '{job}'"),
            );
        }
        let pause = state
            .pause
            .take_if(|(_, of)| of.as_ref().is_none_or(|j| *j == job));
        drop(state);
        pause.map(|(pause, _)| pause)
    };
    if pause == Some(Pause::Before) {
        google.run.hold().await;
    }
    let overrides = request.overrides.unwrap_or_default();
    let timeout = match overrides.timeout {
        None => None,
        Some(value) => {
            let Some(duration) = value
                .strip_suffix('s')
                .and_then(|s| s.parse().ok())
                .and_then(|s| Duration::try_from_secs_f64(s).ok())
                .filter(|d| !d.is_zero() && *d <= Duration::from_hours(168))
            else {
                return error(StatusCode::BAD_REQUEST, "invalid task timeout");
            };
            Some(duration)
        }
    };
    let container = overrides.container_overrides.into_iter().next();
    let container = container.unwrap_or_default();
    let env = container.env.into_iter().map(|v| (v.name, v.value));
    if let Some(Pause::Lost { created, then }) = pause {
        let unavailable = (then > 0).then_some((StatusCode::SERVICE_UNAVAILABLE, then));
        google.run.state.lock().unwrap().fail = unavailable;
        if !created {
            let lost = super::model::Lost {
                job,
                args: container.args,
                env: env.collect(),
                timeout,
            };
            google.run.state.lock().unwrap().lost = Some(lost);
            broken();
        }
    }
    let before = (google.run.state.lock().unwrap().before).take_if(|(of, _)| *of == job);
    if let Some((_, change)) = before {
        change(&google.run);
    }
    let (ran, mut metadata) = {
        let mut state = google.run.state.lock().unwrap();
        let ran = state.create(&job, container.args, env.collect(), timeout);
        let metadata = state.executions.last().map(Execution::resource).unwrap();
        drop(state);
        (ran, metadata)
    };
    google.run.ran(&ran);
    match pause {
        Some(Pause::After) => google.run.hold().await,
        Some(Pause::Lost { .. }) => broken(),
        _ => {}
    }
    metadata["@type"] = json!("type.googleapis.com/google.cloud.run.v2.Execution");
    let operation = format!(
        "projects/{project}/locations/{location}/operations/{}",
        ran.name
    );
    Json(json!({"name": operation, "metadata": metadata})).into_response()
}

/// The execution `name` of `job` the API knows, through `f`; else 404.
fn known(
    google: &Google,
    job: &str,
    name: &str,
    f: impl FnOnce(&mut Execution, Duration) -> Value,
) -> Response {
    let mut state = google.run.state.lock().unwrap();
    let now = state.now();
    let found =
        (state.executions.iter_mut()).find(|e| e.job == job && e.ran.name == name && !e.deleted);
    let found = found.map(|e| f(e, now));
    drop(state);
    found.map_or_else(
        || {
            error(
                StatusCode::NOT_FOUND,
                &format!("Execution {name} does not exist."),
            )
        },
        |value| Json(value).into_response(),
    )
}

/// `jobs.executions.get`.
async fn execution(
    State(google): Shared,
    Path((project, location, job, name)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Some(met) = google.faults.answer(Asked::Execution).await {
        return met;
    }
    let job = job_name(&project, &location, &job);
    if let Some(refused) = google.run.admit(&headers, &google, &job) {
        return refused;
    }
    known(&google, &job, &name, |e, _| e.resource())
}

/// `jobs.executions.cancel`: the path's last segment is `{execution}:cancel`;
/// its running tasks end cancelled, and it answers an `Operation` done at
/// once.
async fn cancel(
    State(google): Shared,
    Path((project, location, job, segment)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(name) = segment.strip_suffix(":cancel") else {
        return error(StatusCode::NOT_FOUND, "no such method");
    };
    let job = job_name(&project, &location, &job);
    if let Some(refused) = google.run.admit(&headers, &google, &job) {
        return refused;
    }
    let operation = format!("projects/{project}/locations/{location}/operations/cancel-{name}");
    known(&google, &job, name, |e, now| {
        e.cancel(now);
        json!({"name": operation, "done": true, "response": e.resource()})
    })
}

/// `jobs.executions.tasks.list`, in pages.
async fn tasks(
    State(google): Shared,
    Path((project, location, job, name)): Path<(String, String, String, String)>,
    Query(q): Query<Listing>,
    headers: HeaderMap,
) -> Response {
    let asked = if q.page_token.is_none() {
        Asked::Tasks
    } else {
        Asked::MoreTasks
    };
    if let Some(met) = google.faults.answer(asked).await {
        return met;
    }
    let job = job_name(&project, &location, &job);
    if let Some(refused) = google.run.admit(&headers, &google, &job) {
        return refused;
    }
    let page = google.run.state.lock().unwrap().page;
    known(&google, &job, &name, |e, _| {
        paged("tasks", e.task_resources(), q.page_token, page)
    })
}

/// `jobs.executions.list`: a page ends at the double's page size, its
/// `nextPageToken` the offset of the next (opaque to the client).
async fn list(
    State(google): Shared,
    Path((project, location, job)): Path<(String, String, String)>,
    Query(q): Query<Listing>,
    headers: HeaderMap,
) -> Response {
    if let Some(met) = google
        .faults
        .answer(if q.page_token.is_none() {
            Asked::Executions
        } else {
            Asked::MoreExecutions
        })
        .await
    {
        return met;
    }
    let job = job_name(&project, &location, &job);
    if let Some(refused) = google.run.admit(&headers, &google, &job) {
        return refused;
    }
    let state = google.run.state.lock().unwrap();
    let all = (state.executions.iter())
        .filter(|e| e.job == job && !e.deleted)
        .map(Execution::resource);
    let (all, page) = (all.collect(), state.page);
    drop(state);
    Json(paged("executions", all, q.page_token, page)).into_response()
}

/// `jobs.list`: the jobs of the location, in pages.
async fn jobs(
    State(google): Shared,
    Path((project, location)): Path<(String, String)>,
    Query(q): Query<Listing>,
    headers: HeaderMap,
) -> Response {
    if let Some(met) = google.faults.answer(Asked::Jobs).await {
        return met;
    }
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let parent = format!("projects/{project}/locations/{location}/jobs/");
    let state = google.run.state.lock().unwrap();
    let all = (state.jobs.iter())
        .filter(|(n, _)| n.starts_with(&parent))
        .map(|(n, j)| j.resource(n));
    let (all, page) = (all.collect(), state.page);
    drop(state);
    Json(paged("jobs", all, q.page_token, page)).into_response()
}

/// `jobs.delete`: the job and its executions, an `Operation` done at once.
async fn delete_job(
    State(google): Shared,
    Path((project, location, job)): Path<(String, String, String)>,
    Query(q): Query<Deleting>,
    headers: HeaderMap,
) -> Response {
    if let Some(met) = google.faults.answer(Asked::Delete).await {
        return met;
    }
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let job = job_name(&project, &location, &job);
    let mut state = google.run.state.lock().unwrap();
    let Some(found) = state.jobs.get(&job) else {
        return error(StatusCode::NOT_FOUND, "Resource not found");
    };
    if q.etag.is_some_and(|etag| etag != found.etag) {
        return error(StatusCode::CONFLICT, "ABORTED: etag mismatch");
    }
    let gone = state.jobs.remove(&job).unwrap().resource(&job);
    state.executions.retain(|e| e.job != job);
    state.made += 1;
    let name = format!(
        "projects/{project}/locations/{location}/operations/delete-{}",
        state.made
    );
    drop(state);
    Json(json!({ "name": name, "done": true, "response": gone })).into_response()
}
