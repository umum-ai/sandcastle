//! Cloud Run's services (Admin API v2), as the remnants list them.
//!
//! `GET /v2/projects/{project}/locations/{location}/services`, in pages, and
//! the test side that makes and drops them (as a stack's apply and destroy
//! would).
//!
//! As the API documents it: a `Service`'s `name` is its full resource name
//! `projects/{project}/locations/{location}/services/{id}`, its `uid` a
//! UUID4 the server assigns; the list has no filter, answers
//! `{"services": [...], "nextPageToken": ...}` and, without `showDeleted`,
//! no deleted service, so no `deleteTime`.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::json;

use super::{Google, Shared, error};

/// The double's services.
#[derive(Default)]
pub struct Services(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    /// Each service by its full name: its `uid` and labels.
    services: BTreeMap<String, (String, BTreeMap<String, String>)>,
    /// Counts the services made, so that no `uid` repeats.
    made: u64,
    /// The largest page a list answers (else 100).
    page: Option<usize>,
}

impl Services {
    /// Makes the service `name` (its full resource name) with `labels`, or
    /// replaces it, and gives its new `uid`.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn service(&self, name: &str, labels: &[(&str, &str)]) -> String {
        let mut inner = self.0.lock().unwrap();
        inner.made += 1;
        let uid = format!("{:08x}-0000-4000-8000-{:012x}", inner.made, inner.made);
        let labels = labels.iter().map(|(k, v)| ((*k).into(), (*v).into()));
        inner
            .services
            .insert(name.into(), (uid.clone(), labels.collect()));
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
            .map(|(n, (uid, _))| (n.clone(), uid.clone()));
        let all = all.collect();
        drop(inner);
        all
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
    Router::new().route(
        "/v2/projects/{project}/locations/{location}/services",
        get(list),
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
        .map(|(name, (uid, labels))| json!({"name": name, "uid": uid, "labels": labels}))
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
