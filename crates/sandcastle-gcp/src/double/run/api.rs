//! The HTTP side of the double's Cloud Run jobs: its routes and methods.

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Execution, Pause};
use crate::double::{Google, Shared, error};

pub(in crate::double) fn routes() -> Router<Arc<Google>> {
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
    let container = request.overrides.container_overrides.into_iter().next();
    let container = container.unwrap_or_default();
    let env = container.env.into_iter().map(|v| (v.name, v.value));
    let (ran, mut metadata) = google.run.create(&job, container.args, env.collect());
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
