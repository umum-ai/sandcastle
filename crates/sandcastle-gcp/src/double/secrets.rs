//! Secret Manager's `versions.get` and `versions.access` (API v1) of a
//! secret's `latest` version, as the adapter reads them, and the test side
//! that creates, changes, disables, denies and deletes secrets.
//!
//! `GET /v1/projects/{project}/secrets/{secret}/versions/latest` answers
//! the newest version's metadata (`name`, `createTime`, `state`), never its
//! data; `…/versions/latest:access` answers its `payload.data` (base64)
//! with `dataCrc32c`, and `400 FAILED_PRECONDITION` when that version is not
//! `ENABLED`. A secret absent, or without a version, is `404`; a secret
//! denied to the caller ([`Secrets::deny`]) is `403` on `:access`, as for an
//! identity without `secretmanager.versions.access` that reads metadata.
//! Every call is recorded ([`Secrets::calls`]): a test tells a read of a
//! value from a read of metadata.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use base64::Engine as _;
use serde_json::json;

use super::{Google, Shared, error};

/// The double's secrets.
#[derive(Default)]
pub struct Secrets(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    /// Each secret's versions by `(project, secret)`, oldest first: data
    /// and whether it is enabled.
    secrets: BTreeMap<(String, String), Vec<(String, bool)>>,
    denied: BTreeSet<String>,
    /// Each call: the secret and whether it was `:access`.
    calls: Vec<(String, bool)>,
}

/// A call the double answered: the secret, and whether it read the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub secret: String,
    pub access: bool,
}

impl Secrets {
    /// Adds a version of `data` to the secret `secret` of `project`, made
    /// when absent: its newest, enabled.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn add(&self, project: &str, secret: &str, data: &str) {
        let key = (project.into(), secret.into());
        (self.0.lock().unwrap().secrets.entry(key))
            .or_default()
            .push((data.into(), true));
    }

    /// Disables the newest version of the secret `secret` of `project`.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned or it has no version.
    pub fn disable(&self, project: &str, secret: &str) {
        let key = (project.into(), secret.into());
        let mut state = self.0.lock().unwrap();
        state
            .secrets
            .get_mut(&key)
            .and_then(|v| v.last_mut())
            .unwrap()
            .1 = false;
        drop(state);
    }

    /// Deletes the secret `secret` of `project` with its versions.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn delete(&self, project: &str, secret: &str) {
        let mut state = self.0.lock().unwrap();
        state.secrets.remove(&(project.into(), secret.into()));
    }

    /// Denies the value of `secret` (in any project) to every caller.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn deny(&self, secret: &str) {
        self.0.lock().unwrap().denied.insert(secret.into());
    }

    /// Every call answered, in order.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn calls(&self) -> Vec<Call> {
        let calls = self.0.lock().unwrap().calls.clone();
        let calls = calls.into_iter();
        calls
            .map(|(secret, access)| Call { secret, access })
            .collect()
    }
}

pub(super) fn routes() -> Router<Arc<Google>> {
    Router::new().route(
        "/v1/projects/{project}/secrets/{secret}/versions/{version}",
        get(version),
    )
}

/// `latest` (metadata) or `latest:access` (the value) of a secret.
async fn version(
    State(google): Shared,
    Path((project, secret, version)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let access = match version.as_str() {
        "latest" => false,
        "latest:access" => true,
        _ => return error(StatusCode::NOT_FOUND, "the double serves latest alone"),
    };
    let mut state = google.secrets.0.lock().unwrap();
    state.calls.push((secret.clone(), access));
    let name = format!("projects/{project}/secrets/{secret}");
    if access && state.denied.contains(&secret) {
        let message = format!(
            "Permission 'secretmanager.versions.access' denied for resource '{name}/versions/latest' (or it may not exist)."
        );
        return error(StatusCode::FORBIDDEN, &message);
    }
    let versions = state.secrets.get(&(project, secret));
    let Some((n, (data, enabled))) = versions.and_then(|v| v.iter().enumerate().next_back()) else {
        return error(
            StatusCode::NOT_FOUND,
            &format!("Secret [{name}] not found or has no versions."),
        );
    };
    let version = format!("{name}/versions/{}", n + 1);
    let state_name = if *enabled { "ENABLED" } else { "DISABLED" };
    if !access {
        let body =
            json!({"name": version, "createTime": "2026-01-01T00:00:00Z", "state": state_name});
        return Json(body).into_response();
    }
    if !enabled {
        return error(
            StatusCode::BAD_REQUEST,
            &format!("{version} is in DISABLED state."),
        );
    }
    let data = base64::engine::general_purpose::STANDARD.encode(data);
    drop(state);
    // dataCrc32c is the client's to check; the adapter does not
    Json(json!({"name": version, "payload": {"data": data}})).into_response()
}
