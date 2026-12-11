//! IAM Service Account Credentials' `generateAccessToken` (API v1), and the
//! test side's view of the tokens it minted.
//!
//! `POST /v1/projects/-/serviceAccounts/{email}:generateAccessToken` with
//! `{"scope": [...], "lifetime": "<n>s"}` answers `{"accessToken",
//! "expireTime"}`: `400` for no scope or a lifetime above one hour (the
//! default maximum, without the organisation policy that extends it), `403`
//! while the test refuses ([`Iam::refuse`]), as for a caller without
//! `iam.serviceAccounts.getAccessToken` on the target. Each mint is
//! recorded with its caller ([`super::Google::accept_as`]); a token is a
//! recognisable test string, `ya29.minted-<n>`.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use sandcastle_core::{
    clock::{Clock, SystemClock},
    staging::rfc3339,
};
use serde::Deserialize;
use serde_json::json;

use super::{Google, Shared, error, faults::Asked};

/// The double's minted tokens.
#[derive(Default)]
pub struct Iam(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    mints: Vec<Mint>,
    refuse: bool,
    clock: Option<Arc<dyn Clock>>,
}

/// A token minted: who asked, for which account, and what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mint {
    /// The caller's identity, else its token.
    pub caller: String,
    /// The target account's email.
    pub target: String,
    pub scope: Vec<String>,
    pub lifetime: String,
    pub token: String,
}

impl Iam {
    /// Expiry times are on `clock` (else the system's).
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn clock(&self, clock: Arc<dyn Clock>) {
        self.0.lock().unwrap().clock = Some(clock);
    }

    /// Refuses (`403`) every mint from now on while `refuse`.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn refuse(&self, refuse: bool) {
        self.0.lock().unwrap().refuse = refuse;
    }

    /// Every token minted, in order.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn mints(&self) -> Vec<Mint> {
        self.0.lock().unwrap().mints.clone()
    }
}

pub(super) fn routes() -> Router<Arc<Google>> {
    Router::new().route(
        "/v1/projects/{project}/serviceAccounts/{account}",
        post(generate),
    )
}

#[derive(Deserialize)]
struct Request {
    #[serde(default)]
    scope: Vec<String>,
    lifetime: Option<String>,
}

/// The lifetime `"<n>s"` (one hour when absent), if valid.
fn lifetime(given: Option<&str>) -> Option<Duration> {
    let Some(given) = given else {
        return Some(Duration::from_hours(1));
    };
    let seconds: f64 = given.strip_suffix('s')?.parse().ok()?;
    Duration::try_from_secs_f64(seconds).ok()
}

async fn generate(
    State(google): Shared,
    Path((project, account)): Path<(String, String)>,
    headers: HeaderMap,
    Json(request): Json<Request>,
) -> Response {
    if let Some(met) = google.faults.answer(Asked::Mint).await {
        return met;
    }
    let Some(caller) = google.caller(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    };
    let target = account.strip_suffix(":generateAccessToken");
    let (Some(target), "-") = (target, project.as_str()) else {
        return error(
            StatusCode::NOT_FOUND,
            "the double serves generateAccessToken alone",
        );
    };
    let lifetime = lifetime(request.lifetime.as_deref());
    let Some(lifetime) = lifetime.filter(|l| *l <= Duration::from_hours(1)) else {
        let message = "The lifetime requested is invalid or exceeds the maximum of 3600s.";
        return error(StatusCode::BAD_REQUEST, message);
    };
    if request.scope.is_empty() {
        return error(StatusCode::BAD_REQUEST, "Scope required.");
    }
    let mut state = google.iam.0.lock().unwrap();
    if state.refuse {
        drop(state);
        let message = format!(
            "Permission 'iam.serviceAccounts.getAccessToken' denied on resource (or it may not exist): projects/-/serviceAccounts/{target}"
        );
        return error(StatusCode::FORBIDDEN, &message);
    }
    let token = format!("ya29.minted-{}", state.mints.len() + 1);
    let now = (state.clock.as_ref()).map_or_else(|| SystemClock.now(), |c| c.now());
    state.mints.push(Mint {
        caller,
        target: target.into(),
        scope: request.scope,
        lifetime: request.lifetime.unwrap_or_default(),
        token: token.clone(),
    });
    drop(state);
    Json(json!({"accessToken": token, "expireTime": rfc3339(now + lifetime)})).into_response()
}
