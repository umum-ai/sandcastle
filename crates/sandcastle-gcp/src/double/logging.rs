//! Cloud Logging's `entries:list` (API v2), as the jobs' adapter reads a
//! Cloud Run job execution's output, and the test side that writes it.
//!
//! `POST /v2/entries:list` takes `resourceNames`, `filter`, `orderBy`,
//! `pageSize` and `pageToken`. The double reads the filter the contract run
//! proved: `resource.type="cloud_run_job"`, `resource.labels.job_name="…"`
//! and `labels."run.googleapis.com/execution_name"="…"`, joined by `AND`;
//! a filter without the three is `400`. With a view set
//! ([`Logging::view`]), only a request naming exactly that view in
//! `resourceNames` is answered, else `403`, as for an identity that reads
//! only that view. It answers the entries the clock has reached, oldest
//! first, each with `insertId`, `timestamp`, `resource`, `labels` and its
//! payload, `textPayload` or, for a line that was JSON, `jsonPayload`. As
//! Cloud Logging may while it searches, a list's first page can be empty
//! with a `nextPageToken` ([`Logging::search`]).

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use sandcastle_core::{
    clock::{Clock, SystemClock},
    staging::rfc3339,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Google, Shared, error, faults::Asked};

/// The double's log entries.
#[derive(Default)]
pub struct Logging(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    entries: Vec<Entry>,
    clock: Option<Arc<dyn Clock>>,
    view: Option<String>,
    search: bool,
    page: Option<usize>,
    /// Each list request's body.
    requests: Vec<Value>,
}

struct Entry {
    job: String,
    execution: String,
    payload: Value,
    at: Duration,
    id: usize,
}

impl Logging {
    /// Entries arrive on `clock` (else the system's).
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn clock(&self, clock: Arc<dyn Clock>) {
        self.0.lock().unwrap().clock = Some(clock);
    }

    /// Answers only a list naming the view `view` (its full resource name).
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn view(&self, view: &str) {
        self.0.lock().unwrap().view = Some(view.into());
    }

    /// Each list's first page is empty, with a `nextPageToken`.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn search(&self) {
        self.0.lock().unwrap().search = true;
    }

    /// Lists at most `n` entries per answer.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn page(&self, n: usize) {
        self.0.lock().unwrap().page = Some(n);
    }

    /// A line `text` of the execution `execution` of the job `job` (its
    /// short name), arriving at `at` since the epoch: `jsonPayload` when it
    /// is a JSON object, else `textPayload`.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn line(&self, job: &str, execution: &str, text: &str, at: Duration) {
        let payload = match serde_json::from_str::<Value>(text) {
            Ok(object @ Value::Object(_)) => json!({ "jsonPayload": object }),
            _ => json!({ "textPayload": text }),
        };
        let mut inner = self.0.lock().unwrap();
        let id = inner.entries.len();
        inner.entries.push(Entry {
            job: job.into(),
            execution: execution.into(),
            payload,
            at,
            id,
        });
    }

    /// The body of each list request, in order.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn requests(&self) -> Vec<Value> {
        self.0.lock().unwrap().requests.clone()
    }
}

pub(super) fn routes() -> Router<Arc<Google>> {
    Router::new().route("/v2/entries:list", post(list))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Request {
    resource_names: Vec<String>,
    filter: String,
    page_size: Option<usize>,
    page_token: Option<String>,
}

/// The quoted value after `key=` in `filter`.
fn value<'a>(filter: &'a str, key: &str) -> Option<&'a str> {
    let rest = &filter[filter.find(&format!("{key}=\""))? + key.len() + 2..];
    rest.split('"').next()
}

async fn list(State(google): Shared, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let request: Request = serde_json::from_value(body.clone()).unwrap_or_default();
    google.logging.0.lock().unwrap().requests.push(body);
    if let Some(met) = google
        .faults
        .answer(if request.page_token.is_none() {
            Asked::Entries
        } else {
            Asked::MoreEntries
        })
        .await
    {
        return met;
    }
    let inner = google.logging.0.lock().unwrap();
    if let Some(view) = &inner.view
        && request.resource_names != [view.clone()]
    {
        return error(StatusCode::FORBIDDEN, "Permission denied on the resource");
    }
    let filter = &request.filter;
    let (job, execution) = (
        value(filter, "resource.labels.job_name"),
        value(filter, "labels.\"run.googleapis.com/execution_name\""),
    );
    let (Some(job), Some(execution)) = (job, execution) else {
        return error(StatusCode::BAD_REQUEST, "the double reads no such filter");
    };
    if value(filter, "resource.type") != Some("cloud_run_job") {
        return error(StatusCode::BAD_REQUEST, "the double reads no such filter");
    }
    if request.page_token.is_none() && inner.search {
        return Json(json!({ "nextPageToken": "0" })).into_response();
    }
    let now = inner
        .clock
        .as_ref()
        .map_or_else(|| SystemClock.now(), |c| c.now());
    let mut found: Vec<&Entry> = (inner.entries.iter())
        .filter(|e| e.job == job && e.execution == execution && e.at <= now)
        .collect();
    found.sort_by_key(|e| (e.at, e.id));
    let from: usize = (request.page_token.as_deref()).map_or(0, |t| t.parse().unwrap_or(0));
    let page = request
        .page_size
        .unwrap_or(50)
        .min(inner.page.unwrap_or(1000));
    let entries: Vec<Value> = (found.iter().skip(from).take(page))
        .map(|e| {
            let mut entry = json!({
                "insertId": format!("e{}", e.id),
                "timestamp": rfc3339(e.at),
                "resource": {"type": "cloud_run_job", "labels": {"job_name": e.job}},
                "labels": {"run.googleapis.com/execution_name": e.execution},
            });
            for (k, v) in e.payload.as_object().into_iter().flatten() {
                entry[k] = v.clone();
            }
            entry
        })
        .collect();
    let next = (found.len() > from + page).then(|| (from + page).to_string());
    drop(inner);
    let mut body = json!({});
    if !entries.is_empty() {
        body["entries"] = json!(entries);
    }
    if let Some(next) = next {
        body["nextPageToken"] = json!(next);
    }
    Json(body).into_response()
}
