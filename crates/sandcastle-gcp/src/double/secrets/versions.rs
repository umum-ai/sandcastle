//! Secret Manager's versions of a secret (API v1): `secrets.addVersion`,
//! `versions.list` and `versions.destroy`.
//!
//! `POST …/secrets/{secret}:addVersion` with `{"payload": {"data":
//! base64}}` adds the secret's newest version, `ENABLED`, and answers it (a
//! `SecretVersion`, no data); `404` for a secret absent. `GET
//! …/secrets/{secret}/versions` answers `versions` newest first, in pages
//! (`pageSize`, else the double's 2; `nextPageToken`), only those of a
//! state when `filter` is `state:<STATE>` (no other filter is known here).
//! `POST …/versions/{n}:destroy` makes the version `DESTROYED`, its data
//! gone, and answers it.

use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use base64::Engine as _;
use serde::Deserialize;
use serde_json::json;

use super::{super::Shared, Asked, error, resource};

/// The largest page the double answers when the request names none.
const PAGE: usize = 2;

#[derive(Deserialize)]
pub(super) struct Added {
    payload: Payload,
}

#[derive(Deserialize)]
struct Payload {
    data: String,
}

/// `secrets.addVersion`.
pub(super) async fn add(
    State(google): Shared,
    Path((project, secret)): Path<(String, String)>,
    headers: HeaderMap,
    Json(added): Json<Added>,
) -> Response {
    if let Some(met) = google.faults.answer(Asked::AddVersion).await {
        return met;
    }
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let Some(secret) = secret.strip_suffix(":addVersion") else {
        return error(StatusCode::NOT_FOUND, "the double serves addVersion alone");
    };
    let decoded = base64::engine::general_purpose::STANDARD.decode(added.payload.data);
    let Some(data) = decoded.ok().and_then(|d| String::from_utf8(d).ok()) else {
        return error(StatusCode::BAD_REQUEST, "payload.data is not base64 text");
    };
    let mut state = google.secrets.0.lock().unwrap();
    state.calls.push((secret.into(), false));
    let key = (project, secret.to_owned());
    let name = format!("projects/{}/secrets/{secret}", key.0);
    let Some(n) = state.push(&key, &data) else {
        return error(
            StatusCode::NOT_FOUND,
            &format!("Secret [{name}] not found."),
        );
    };
    let body = resource(&name, n, &state.secrets[&key][n - 1]);
    drop(state);
    Json(body).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Listing {
    filter: Option<String>,
    page_token: Option<String>,
    page_size: Option<usize>,
}

/// `versions.list`.
pub(super) async fn list(
    State(google): Shared,
    Path((project, secret)): Path<(String, String)>,
    Query(q): Query<Listing>,
    headers: HeaderMap,
) -> Response {
    let asked = if q.page_token.is_none() {
        Asked::Versions
    } else {
        Asked::MoreVersions
    };
    if let Some(met) = google.faults.answer(asked).await {
        return met;
    }
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let wanted = match q.filter.as_deref() {
        None => None,
        Some(f) => match f.strip_prefix("state:") {
            Some(s) => Some(s.to_owned()),
            None => return error(StatusCode::BAD_REQUEST, "Invalid filter"),
        },
    };
    let from: usize = match q.page_token.as_deref().map(str::parse).transpose() {
        Ok(from) => from.unwrap_or_default(),
        Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid page token"),
    };
    let page = q.page_size.filter(|p| *p > 0).unwrap_or(PAGE);
    let mut state = google.secrets.0.lock().unwrap();
    state.calls.push((secret.clone(), false));
    let name = format!("projects/{project}/secrets/{secret}");
    let Some(versions) = state.secrets.get(&(project, secret)) else {
        return error(
            StatusCode::NOT_FOUND,
            &format!("Secret [{name}] not found."),
        );
    };
    let newest_first = versions.iter().enumerate().rev();
    let listed: Vec<_> = newest_first
        .filter(|(_, v)| wanted.as_deref().is_none_or(|s| v.state == s))
        .map(|(n, v)| resource(&name, n + 1, v))
        .collect();
    drop(state);
    let shown: Vec<_> = listed.iter().skip(from).take(page).collect();
    let mut body = json!({});
    if !shown.is_empty() {
        body["versions"] = json!(shown);
    }
    if from + page < listed.len() {
        body["nextPageToken"] = json!((from + page).to_string());
    }
    Json(body).into_response()
}

/// `versions.destroy` (`{n}:destroy`).
pub(super) async fn destroy(
    State(google): Shared,
    Path((project, secret, version)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Some(met) = google.faults.answer(Asked::DestroyVersion).await {
        return met;
    }
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let n = version.strip_suffix(":destroy").map(str::parse::<usize>);
    let Some(Ok(n)) = n else {
        return error(
            StatusCode::NOT_FOUND,
            "the double destroys a version by number",
        );
    };
    let mut state = google.secrets.0.lock().unwrap();
    state.calls.push((secret.clone(), false));
    let name = format!("projects/{project}/secrets/{secret}");
    let found = state.secrets.get_mut(&(project, secret));
    let Some(found) = found.and_then(|v| v.get_mut(n.wrapping_sub(1))) else {
        let message = format!("Secret Version [{name}/versions/{n}] not found.");
        return error(StatusCode::NOT_FOUND, &message);
    };
    found.state = "DESTROYED";
    found.data.clear();
    let body = resource(&name, n, found);
    drop(state);
    Json(body).into_response()
}
