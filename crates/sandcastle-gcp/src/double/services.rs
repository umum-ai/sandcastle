//! Cloud Run's services (Admin API v2), as the remnants list and remove
//! them.
//!
//! `GET /v2/projects/{project}/locations/{location}/services`, in pages; `GET`
//! and `DELETE` of one service, `…/services/{id}`; and the test side that
//! makes and drops them (as a stack's apply and destroy would).
//!
//! As the API documents it: a `Service`'s `name` is its full resource name
//! `projects/{project}/locations/{location}/services/{id}`, its `uid` a
//! UUID4 the server assigns, `creator` the email of the identity that
//! created it, `createTime` when (the test gives both, from its clock), and
//! `etag` a fingerprint of its version; the list has no filter, answers
//! `{"services": [...], "nextPageToken": ...}` and, without `showDeleted`,
//! no deleted service, so no `deleteTime`. A `DELETE` whose `etag` is not
//! the service's is refused `409 ABORTED`, an unknown service `404`; a
//! delete answers its long-running `Operation`, done at once here (the
//! service gone), or with [`Services::slow`] only when `operations.get` reads
//! it.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use sandcastle_core::staging::rfc3339;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Google, Shared, error, faults::Asked};

/// The double's services.
#[derive(Default)]
pub struct Services(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    /// Each service by its full name.
    services: BTreeMap<String, Service>,
    /// Counts the services made, so that no `uid` or `etag` repeats.
    made: u64,
    /// The largest page a list answers (else 100).
    page: Option<usize>,
    /// A service made anew under this name, by this creator at this time,
    /// right after a `GET` of it answers: another writer between a client's
    /// read and its next call.
    replace: Option<(String, String, Duration)>,
    /// A delete's operation is not done yet when it is answered.
    slow: bool,
}

struct Service {
    uid: String,
    labels: BTreeMap<String, String>,
    creator: String,
    created: String,
    etag: String,
}

impl Service {
    fn resource(&self, name: &str) -> Value {
        json!({"name": name, "uid": self.uid, "labels": self.labels,
            "creator": self.creator, "createTime": self.created, "etag": self.etag})
    }
}

impl Services {
    /// Makes the service `name` (its full resource name) with `labels`, as
    /// `creator` at `at` since the epoch, or replaces it, and gives its new
    /// `uid`.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn service(
        &self,
        name: &str,
        labels: &[(&str, &str)],
        creator: &str,
        at: Duration,
    ) -> String {
        let mut inner = self.0.lock().unwrap();
        inner.made += 1;
        let uid = format!("{:08x}-0000-4000-8000-{:012x}", inner.made, inner.made);
        let labels = labels.iter().map(|(k, v)| ((*k).into(), (*v).into()));
        let service = Service {
            uid: uid.clone(),
            labels: labels.collect(),
            creator: creator.into(),
            created: rfc3339(at),
            etag: format!("\"e{}\"", inner.made),
        };
        inner.services.insert(name.into(), service);
        uid
    }

    /// Deletes the service `name`, if it is there.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn drop_service(&self, name: &str) {
        self.0.lock().unwrap().services.remove(name);
    }

    /// Each service's full name and `uid`.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn services(&self) -> BTreeMap<String, String> {
        let inner = self.0.lock().unwrap();
        let all = inner
            .services
            .iter()
            .map(|(n, s)| (n.clone(), s.uid.clone()));
        let all = all.collect();
        drop(inner);
        all
    }

    /// Makes the service `name` anew with its labels (a new `uid` and
    /// `etag`), as `creator` at `at`, right after the next `GET` of it has
    /// answered.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn replace_after_get(&self, name: &str, creator: &str, at: Duration) {
        self.0.lock().unwrap().replace = Some((name.into(), creator.into(), at));
    }

    /// A delete is answered from now on before its operation is done: the
    /// next read of the operation finds it so.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn slow(&self) {
        self.0.lock().unwrap().slow = true;
    }

    /// Lists at most `page` services per answer.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn page(&self, page: usize) {
        self.0.lock().unwrap().page = Some(page);
    }
}

pub(super) fn routes() -> Router<Arc<Google>> {
    Router::new()
        .route(
            "/v2/projects/{project}/locations/{location}/services",
            get(list),
        )
        .route(
            "/v2/projects/{project}/locations/{location}/services/{id}",
            get(one).delete(delete),
        )
        .route(
            "/v2/projects/{project}/locations/{location}/operations/{id}",
            get(operation),
        )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listing {
    page_token: Option<String>,
}

/// The services under the parent by name; a page ends at the double's page
/// size, its `nextPageToken` the last name given (opaque to the client).
async fn list(
    State(google): Shared,
    Path((project, location)): Path<(String, String)>,
    Query(q): Query<Listing>,
    headers: HeaderMap,
) -> Response {
    if let Some(met) = google
        .faults
        .answer(if q.page_token.is_none() {
            Asked::Services
        } else {
            Asked::MoreServices
        })
        .await
    {
        return met;
    }
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let prefix = format!("projects/{project}/locations/{location}/services/");
    let after = q.page_token.unwrap_or_default();
    let inner = google.services.0.lock().unwrap();
    let under: Vec<_> = inner
        .services
        .iter()
        .filter(|(name, _)| name.starts_with(&prefix) && **name > after)
        .collect();
    let page = inner.page.unwrap_or(100);
    let services: Vec<_> = under
        .iter()
        .take(page)
        .map(|(name, s)| s.resource(name))
        .collect();
    let next = (under.len() > page).then(|| under[page - 1].0.clone());
    drop(inner);
    let mut body = json!({});
    if !services.is_empty() {
        body["services"] = json!(services);
    }
    if let Some(next) = next {
        body["nextPageToken"] = json!(next);
    }
    Json(body).into_response()
}

/// The service's full name from the path.
fn full(project: &str, location: &str, id: &str) -> String {
    format!("projects/{project}/locations/{location}/services/{id}")
}

async fn one(
    State(google): Shared,
    Path((project, location, id)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Some(met) = google.faults.answer(Asked::Service).await {
        return met;
    }
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let name = full(&project, &location, &id);
    let (found, replace) = {
        let mut inner = google.services.0.lock().unwrap();
        let found = inner.services.get(&name);
        let labels = found.map(|s| s.labels.clone()).unwrap_or_default();
        let found = found.map(|s| s.resource(&name));
        let replace = inner.replace.take_if(|(n, _, _)| *n == name);
        drop(inner);
        (found, replace.map(|(_, creator, at)| (labels, creator, at)))
    };
    if let Some((labels, creator, at)) = replace {
        let labels: Vec<_> = labels
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        google.services.service(&name, &labels, &creator, at);
    }
    found.map_or_else(
        || error(StatusCode::NOT_FOUND, &format!("Resource '{id}' not found")),
        |service| Json(service).into_response(),
    )
}

#[derive(Deserialize)]
struct Deleting {
    etag: Option<String>,
}

async fn delete(
    State(google): Shared,
    Path((project, location, id)): Path<(String, String, String)>,
    Query(q): Query<Deleting>,
    headers: HeaderMap,
) -> Response {
    if let Some(met) = google.faults.answer(Asked::Delete).await {
        return met;
    }
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let name = full(&project, &location, &id);
    let mut inner = google.services.0.lock().unwrap();
    let Some(service) = inner.services.get(&name) else {
        return error(StatusCode::NOT_FOUND, &format!("Resource '{id}' not found"));
    };
    if q.etag.is_some_and(|etag| etag != service.etag) {
        return error(StatusCode::CONFLICT, "etag mismatch");
    }
    let gone = inner.services.remove(&name).unwrap().resource(&name);
    let slow = inner.slow;
    drop(inner);
    let operation = format!("projects/{project}/locations/{location}/operations/delete-{id}");
    if slow {
        return Json(json!({ "name": operation })).into_response();
    }
    Json(json!({"name": operation, "done": true, "response": gone})).into_response()
}

/// `operations.get` of a delete's operation: done.
async fn operation(
    State(google): Shared,
    Path((project, location, id)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Some(met) = google.faults.answer(Asked::Operation).await {
        return met;
    }
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let name = format!("projects/{project}/locations/{location}/operations/{id}");
    Json(json!({"name": name, "done": true, "response": {}})).into_response()
}
