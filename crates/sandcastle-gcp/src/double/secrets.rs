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
//! value from a read of metadata. A version's `createTime` is on the
//! double's clock ([`Secrets::clock`]). The versions' `addVersion`, list
//! and destroy are [`versions`]'.

mod versions;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::Engine as _;
use sandcastle_core::{
    clock::{Clock, SystemClock},
    staging::rfc3339,
};
use serde_json::{Value, json};

use super::{Google, Shared, error, faults::Asked};

/// The double's secrets.
#[derive(Default)]
pub struct Secrets(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    /// Each secret's versions by `(project, secret)`, oldest first (the
    /// version `n` at `n - 1`).
    secrets: BTreeMap<(String, String), Vec<Version>>,
    denied: BTreeSet<String>,
    /// Each call: the secret and whether it was `:access`.
    calls: Vec<(String, bool)>,
    clock: Option<Arc<dyn Clock>>,
}

/// A secret's version: its data (none once destroyed), state and
/// `createTime`.
struct Version {
    data: String,
    state: &'static str,
    created: Duration,
}

impl Inner {
    fn now(&self) -> Duration {
        (self.clock.as_ref()).map_or_else(|| SystemClock.now(), |c| c.now())
    }

    /// Adds `data` as the newest version of `key`, which must exist.
    fn push(&mut self, key: &(String, String), data: &str) -> Option<usize> {
        let created = self.now();
        let versions = self.secrets.get_mut(key)?;
        versions.push(Version {
            data: data.into(),
            state: "ENABLED",
            created,
        });
        Some(versions.len())
    }
}

/// The `SecretVersion` resource of the version `n` of the secret `name`.
fn resource(name: &str, n: usize, version: &Version) -> Value {
    json!({"name": format!("{name}/versions/{n}"), "createTime": rfc3339(version.created),
           "state": version.state})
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
        let mut state = self.0.lock().unwrap();
        state.secrets.entry(key.clone()).or_default();
        state.push(&key, data);
    }

    /// Makes the secret `secret` of `project`, with no version, when absent.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn create(&self, project: &str, secret: &str) {
        let key = (project.into(), secret.into());
        self.0.lock().unwrap().secrets.entry(key).or_default();
    }

    /// Versions are created on `clock` (else the system's).
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn clock(&self, clock: Arc<dyn Clock>) {
        self.0.lock().unwrap().clock = Some(clock);
    }

    /// The versions of the secret `secret` of `project`, oldest first:
    /// each one's state and data (empty once destroyed).
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn versions(&self, project: &str, secret: &str) -> Vec<(String, String)> {
        let state = self.0.lock().unwrap();
        let versions = state.secrets.get(&(project.into(), secret.into()));
        let versions = versions.map(|v| v.iter().map(|v| (v.state.into(), v.data.clone())));
        let versions = versions.into_iter().flatten().collect();
        drop(state);
        versions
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
            .state = "DISABLED";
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
    Router::new()
        .route(
            "/v1/projects/{project}/secrets/{secret}/versions/{version}",
            get(version).post(versions::destroy),
        )
        .route(
            "/v1/projects/{project}/secrets/{secret}/versions",
            get(versions::list),
        )
        .route(
            "/v1/projects/{project}/secrets/{secret}",
            post(versions::add),
        )
}

/// `latest` (metadata) or `latest:access` (the value) of a secret.
async fn version(
    State(google): Shared,
    Path((project, secret, version)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let asked = if version == "latest:access" {
        Asked::SecretValue
    } else {
        Asked::Secret
    };
    if let Some(met) = google.faults.answer(asked).await {
        return met;
    }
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
    let Some((n, found)) = versions.and_then(|v| v.iter().enumerate().next_back()) else {
        return error(
            StatusCode::NOT_FOUND,
            &format!("Secret [{name}] not found or has no versions."),
        );
    };
    let body = resource(&name, n + 1, found);
    if !access {
        return Json(body).into_response();
    }
    let version = &body["name"];
    if found.state != "ENABLED" {
        let message = format!("{} is in {} state.", version.as_str().unwrap(), found.state);
        return error(StatusCode::BAD_REQUEST, &message);
    }
    let data = base64::engine::general_purpose::STANDARD.encode(&found.data);
    let version = version.clone();
    drop(state);
    // dataCrc32c is the client's to check; the adapter does not
    Json(json!({"name": version, "payload": {"data": data}})).into_response()
}
