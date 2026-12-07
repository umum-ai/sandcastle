//! The in-process double of the Google APIs this crate calls (PRD §13).
//!
//! Scripted from their documentation, it does nothing they do not: the
//! metadata server's token of the default identity, and Cloud Storage's
//! JSON API on objects (media download with `x-goog-generation`, media
//! upload, delete, list by prefix in pages) with `ifGenerationMatch`. Its
//! generations are as Cloud Storage's: nonzero, unique per object name over
//! time and in no order a client may rely on (they are not 1, 2, …).
//! Every Cloud Storage call needs a token the double's metadata server
//! issued, or one given to [`Google::accept`].

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::json;

use crate::credentials::TOKEN_PATH;

/// How long the metadata server's tokens live, as `expires_in` says.
pub const TOKEN_SECONDS: u64 = 3599;

#[derive(Default)]
pub struct Google {
    state: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// Each object by bucket and name: its generation and bytes.
    objects: BTreeMap<(String, String), (u64, Vec<u8>)>,
    /// Counts the generations handed out, scrambled into each.
    written: u64,
    tokens: BTreeSet<String>,
    /// The tokens the metadata server issued.
    issued: u64,
    /// The largest page a list answers (else Cloud Storage's 1000).
    page: Option<usize>,
}

type Shared = State<Arc<Google>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Conditions {
    if_generation_match: Option<u64>,
    name: Option<String>,
    alt: Option<String>,
    prefix: Option<String>,
    page_token: Option<String>,
}

fn error(status: StatusCode, message: &str) -> Response {
    let body = json!({"error": {"code": status.as_u16(), "message": message}});
    (status, Json(body)).into_response()
}

impl Google {
    /// Takes `token` as a valid access token.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn accept(&self, token: &str) {
        self.state.lock().unwrap().tokens.insert(token.into());
    }

    /// Lists at most `page` objects per answer.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn page(&self, page: usize) {
        self.state.lock().unwrap().page = Some(page);
    }

    /// How many tokens the metadata server issued.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn issued(&self) -> u64 {
        self.state.lock().unwrap().issued
    }

    /// The names of the objects of `bucket`, sorted.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn names(&self, bucket: &str) -> Vec<String> {
        let state = self.state.lock().unwrap();
        let keys = state.objects.keys().filter(|(b, _)| b == bucket);
        let names = keys.map(|(_, name)| name.clone()).collect();
        drop(state);
        names
    }

    /// The double's routes.
    pub fn router(self: Arc<Self>) -> Router {
        Router::new()
            .route(TOKEN_PATH, get(token))
            .route("/storage/v1/b/{bucket}/o", get(list))
            .route(
                "/storage/v1/b/{bucket}/o/{object}",
                get(download).delete(delete),
            )
            .route(
                "/upload/storage/v1/b/{bucket}/o",
                axum::routing::post(upload),
            )
            .with_state(self)
    }

    /// Serves the double on a port of the loopback address and gives its base
    /// URL; it runs until the runtime ends.
    ///
    /// # Panics
    ///
    /// When no port can be bound.
    pub async fn serve(self: Arc<Self>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = self.router();
        tokio::spawn(async move { axum::serve(listener, router).await });
        url
    }

    fn authorized(&self, headers: &HeaderMap) -> bool {
        let token = headers.get("authorization").and_then(|h| h.to_str().ok());
        let token = token.and_then(|h| h.strip_prefix("Bearer "));
        token.is_some_and(|t| self.state.lock().unwrap().tokens.contains(t))
    }
}

impl Inner {
    /// A generation no object had: the count of writes times an odd
    /// constant, modulo 2^63 (a bijection, so never one given before).
    const fn generation(&mut self) -> u64 {
        self.written += 1;
        self.written.wrapping_mul(0x9E37_79B9_7F4A_7C15) & (u64::MAX >> 1)
    }
}

async fn token(State(google): Shared, headers: HeaderMap) -> Response {
    if headers.get("metadata-flavor").and_then(|h| h.to_str().ok()) != Some("Google") {
        return error(
            StatusCode::FORBIDDEN,
            "Missing Metadata-Flavor:Google header",
        );
    }
    let mut state = google.state.lock().unwrap();
    state.issued += 1;
    let token = format!("ya29.double-{}", state.issued);
    state.tokens.insert(token.clone());
    drop(state);
    let body = json!({"access_token": token, "expires_in": TOKEN_SECONDS, "token_type": "Bearer"});
    Json(body).into_response()
}

async fn download(
    State(google): Shared,
    Path((bucket, object)): Path<(String, String)>,
    Query(q): Query<Conditions>,
    headers: HeaderMap,
) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let found = google
        .state
        .lock()
        .unwrap()
        .objects
        .get(&(bucket.clone(), object.clone()))
        .cloned();
    let Some((generation, bytes)) = found else {
        return error(StatusCode::NOT_FOUND, "No such object");
    };
    if q.alt.as_deref() == Some("media") {
        let header = [("x-goog-generation", generation.to_string())];
        return (header, bytes).into_response();
    }
    let body = json!({"bucket": bucket, "name": object, "generation": generation.to_string()});
    Json(body).into_response()
}

async fn upload(
    State(google): Shared,
    Path(bucket): Path<String>,
    Query(q): Query<Conditions>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let Some(name) = q.name else {
        return error(StatusCode::BAD_REQUEST, "Required parameter: name");
    };
    let mut state = google.state.lock().unwrap();
    let key = (bucket.clone(), name.clone());
    let current = state.objects.get(&key).map_or(0, |(g, _)| *g);
    if q.if_generation_match.is_some_and(|want| want != current) {
        return error(
            StatusCode::PRECONDITION_FAILED,
            "At least one of the pre-conditions you specified did not hold.",
        );
    }
    let generation = state.generation();
    state.objects.insert(key, (generation, body.to_vec()));
    drop(state);
    let body = json!({"bucket": bucket, "name": name, "generation": generation.to_string()});
    Json(body).into_response()
}

async fn delete(
    State(google): Shared,
    Path((bucket, object)): Path<(String, String)>,
    Query(q): Query<Conditions>,
    headers: HeaderMap,
) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let mut state = google.state.lock().unwrap();
    let key = (bucket, object);
    let Some((generation, _)) = state.objects.get(&key) else {
        return error(StatusCode::NOT_FOUND, "No such object");
    };
    if q.if_generation_match
        .is_some_and(|want| want != *generation)
    {
        return error(
            StatusCode::PRECONDITION_FAILED,
            "At least one of the pre-conditions you specified did not hold.",
        );
    }
    state.objects.remove(&key);
    drop(state);
    StatusCode::NO_CONTENT.into_response()
}

/// Names in lexicographic order; a page ends at the double's page size,
/// its `nextPageToken` the last name given (opaque to the client).
async fn list(
    State(google): Shared,
    Path(bucket): Path<String>,
    Query(q): Query<Conditions>,
    headers: HeaderMap,
) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let state = google.state.lock().unwrap();
    let prefix = q.prefix.unwrap_or_default();
    let after = q.page_token.unwrap_or_default();
    let names: Vec<&String> = state
        .objects
        .keys()
        .filter(|(b, name)| *b == bucket && name.starts_with(&prefix) && **name > *after)
        .map(|(_, name)| name)
        .collect();
    let page = state.page.unwrap_or(1000);
    let items: Vec<_> = names
        .iter()
        .take(page)
        .map(|n| json!({"name": n}))
        .collect();
    let next = (names.len() > page).then(|| names[page - 1].clone());
    drop(state);
    let mut body = json!({"kind": "storage#objects"});
    if !items.is_empty() {
        body["items"] = json!(items);
    }
    if let Some(next) = next {
        body["nextPageToken"] = json!(next);
    }
    Json(body).into_response()
}
