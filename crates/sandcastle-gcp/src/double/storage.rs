//! Cloud Storage's JSON API on objects, and the test side's reads and
//! writes of them.
//!
//! For the contract suite's cleanup, `buckets.list` (by `project` and
//! `prefix`, one page) and `buckets.delete` (409 while the bucket holds an
//! object); for the shared states, `buckets.testIamPermissions`, answered
//! for its caller alone, and the log of every call of the objects.

use std::{collections::BTreeSet, sync::Arc};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{self, get, post},
};
use sandcastle_core::kinds;
use serde::Deserialize;
use serde_json::json;

use super::{Google, Inner, Shared, error, faults::Asked};
use crate::{read_state::STATE_OBJECT, state::LOCK_OBJECT};

/// One call of Cloud Storage's objects: its method (`GET` of metadata,
/// `MEDIA` a download, `LIST`, `POST` an upload, `DELETE`), bucket, object (empty for
/// a list) and caller (its identity, else its token).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageCall {
    pub method: String,
    pub bucket: String,
    pub object: String,
    pub caller: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Conditions {
    if_generation_match: Option<u64>,
    name: Option<String>,
    alt: Option<String>,
    prefix: Option<String>,
    page_token: Option<String>,
}

impl Inner {
    /// A generation no object had: the count of writes times an odd
    /// constant, modulo 2^63 (a bijection, so never one given before).
    const fn generation(&mut self) -> u64 {
        self.written += 1;
        self.written.wrapping_mul(0x9E37_79B9_7F4A_7C15) & (u64::MAX >> 1)
    }
}

impl Google {
    /// Makes the empty bucket `name`.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn bucket(&self, name: &str) {
        self.state.lock().unwrap().buckets.insert(name.into());
    }

    /// The buckets: those made and those holding an object.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn buckets(&self) -> BTreeSet<String> {
        let state = self.state.lock().unwrap();
        let mut all = state.buckets.clone();
        all.extend(state.objects.keys().map(|(b, _)| b.clone()));
        drop(state);
        all
    }

    /// The object `name` of `bucket`: its generation and bytes.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn object(&self, bucket: &str, name: &str) -> Option<(u64, Vec<u8>)> {
        let state = self.state.lock().unwrap();
        state.objects.get(&(bucket.into(), name.into())).cloned()
    }

    /// Writes `bytes` as the object `name` of `bucket`, while its
    /// generation is `if_generation` (0: absent) when one is given: its new
    /// generation, `None` when the precondition failed.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn put(
        &self,
        bucket: &str,
        name: &str,
        bytes: &[u8],
        if_generation: Option<u64>,
    ) -> Option<u64> {
        let mut state = self.state.lock().unwrap();
        let key = (bucket.to_owned(), name.to_owned());
        let current = state.objects.get(&key).map_or(0, |(g, _)| *g);
        if if_generation.is_some_and(|want| want != current) {
            return None;
        }
        let generation = state.generation();
        state.objects.insert(key, (generation, bytes.to_vec()));
        drop(state);
        Some(generation)
    }

    /// Makes `bucket` an instance's Store: an upload of a record of a kind
    /// [`sandcastle_core::kinds`] lacks is refused there.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn store(&self, bucket: &str) {
        self.state.lock().unwrap().store = Some(bucket.into());
    }

    /// Puts back the object `name` of `bucket` as it was recorded, at its
    /// generation; no later write gets that of an object put back.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn restore(&self, bucket: &str, name: &str, generation: u64, bytes: &[u8]) {
        let mut state = self.state.lock().unwrap();
        // more writes than any recording's double counted
        state.written |= 1 << 40;
        let key = (bucket.to_owned(), name.to_owned());
        state.objects.insert(key, (generation, bytes.to_vec()));
    }

    /// Replaces the object `name` of `bucket` with `bytes`, a new
    /// generation, right after the next read of its bytes.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn replace_after_read(&self, bucket: &str, name: &str, bytes: &[u8]) {
        let key = (bucket.to_owned(), name.to_owned());
        (self.state.lock().unwrap().replaced).insert(key, bytes.to_vec());
    }

    /// Every call of Cloud Storage's objects so far, in order.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn storage_calls(&self) -> Vec<StorageCall> {
        self.state.lock().unwrap().calls.clone()
    }

    /// Grants the identity `caller` (an email, or a token given to
    /// [`Google::accept`]) the permissions `permissions` on `bucket`, as
    /// `buckets.testIamPermissions` reports them to that caller alone.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn grant_bucket(&self, bucket: &str, caller: &str, permissions: &[&str]) {
        let permissions = permissions.iter().map(|p| (*p).to_owned());
        (self.state.lock().unwrap().grants)
            .entry((bucket.into(), caller.into()))
            .or_default()
            .extend(permissions);
    }

    /// Notes the call: what it meets instead of its answer, if anything.
    async fn called(
        &self,
        method: &str,
        bucket: &str,
        object: &str,
        headers: &HeaderMap,
    ) -> Option<Response> {
        let caller = self.caller(headers).unwrap_or_default();
        self.state.lock().unwrap().calls.push(StorageCall {
            method: method.into(),
            bucket: bucket.into(),
            object: object.into(),
            caller,
        });
        let lock = object.ends_with(LOCK_OBJECT);
        let context = object.starts_with("contexts/");
        let asked = match method {
            "MEDIA" if object.ends_with(STATE_OBJECT) => Asked::State,
            "MEDIA" if lock => Asked::Lock,
            "MEDIA" if object.ends_with("default.tflock") => Asked::ToolLock,
            "POST" if lock => Asked::TakeLock,
            "POST" if context => Asked::Stage,
            "DELETE" if lock => Asked::Unlock,
            "DELETE" if context => Asked::Unstage,
            "LIST" => Asked::Names,
            "MEDIA" => Asked::Read(self.record(bucket, object)?),
            "POST" => Asked::Put(self.record(bucket, object)?),
            _ => return None,
        };
        self.faults.answer(asked).await
    }

    /// How the keys of the kind of `object` begin; `None` for no record of
    /// the Store.
    fn record(&self, bucket: &str, object: &str) -> Option<&'static str> {
        let store = self.state.lock().unwrap().store.clone();
        let kind = kinds::of(object).filter(|_| store.as_deref() == Some(bucket))?;
        kind.keys.split('<').next()
    }

    /// Deletes the object `name` of `bucket`, if it is there.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn remove(&self, bucket: &str, name: &str) {
        let key = (bucket.to_owned(), name.to_owned());
        self.state.lock().unwrap().objects.remove(&key);
    }
}

pub(super) fn routes() -> Router<Arc<Google>> {
    Router::new()
        .route("/storage/v1/b", get(buckets))
        .route("/storage/v1/b/{bucket}", routing::delete(drop_bucket))
        .route(
            "/storage/v1/b/{bucket}/iam/testPermissions",
            get(test_permissions),
        )
        .route("/storage/v1/b/{bucket}/o", get(list))
        .route(
            "/storage/v1/b/{bucket}/o/{object}",
            get(download).delete(delete),
        )
        .route("/upload/storage/v1/b/{bucket}/o", post(upload))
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
    let media = q.alt.as_deref() == Some("media");
    let method = if media { "MEDIA" } else { "GET" };
    if let Some(met) = google.called(method, &bucket, &object, &headers).await {
        return met;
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
        let key = (bucket, object);
        let next = google.state.lock().unwrap().replaced.remove(&key);
        if let Some(next) = next {
            google.put(&key.0, &key.1, &next, None);
        }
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
    if let Some(met) = google.called("POST", &bucket, &name, &headers).await {
        return met;
    }
    let store = google.state.lock().unwrap().store.clone();
    if store.as_ref() == Some(&bucket) && kinds::of(&name).is_none() {
        let refused = format!("sandcastle-core/src/kinds.rs names no kind of the record {name}");
        return error(StatusCode::BAD_REQUEST, &refused);
    }
    let Some(generation) = google.put(&bucket, &name, &body, q.if_generation_match) else {
        return error(
            StatusCode::PRECONDITION_FAILED,
            "At least one of the pre-conditions you specified did not hold.",
        );
    };
    // written: its answer may be lost, or slow
    let written = if name.ends_with(LOCK_OBJECT) {
        Some(Asked::TookLock)
    } else if name.starts_with("contexts/") {
        Some(Asked::Staged)
    } else {
        google.record(&bucket, &name).map(Asked::Wrote)
    };
    let body = json!({"bucket": bucket, "name": name, "generation": generation.to_string()});
    match written {
        Some(asked) => {
            let met = google.faults.answer(asked).await;
            met.unwrap_or_else(|| google.faults.paced(asked, &body))
        }
        None => Json(body).into_response(),
    }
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
    if let Some(met) = google.called("DELETE", &bucket, &object, &headers).await {
        return met;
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
    if let Some(met) = google.called("LIST", &bucket, "", &headers).await {
        return met;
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
    google.faults.paced(Asked::Names, &body)
}

/// `buckets.list`: the buckets whose name begins with `prefix`, in one page
/// (the double has one project).
async fn buckets(
    State(google): Shared,
    Query(q): Query<Conditions>,
    headers: HeaderMap,
) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let prefix = q.prefix.unwrap_or_default();
    let items: Vec<_> = (google.buckets().into_iter())
        .filter(|b| b.starts_with(&prefix))
        .map(|b| json!({ "name": b }))
        .collect();
    let mut body = json!({"kind": "storage#buckets"});
    if !items.is_empty() {
        body["items"] = json!(items);
    }
    Json(body).into_response()
}

/// `buckets.delete`: only an empty bucket.
async fn drop_bucket(
    State(google): Shared,
    Path(bucket): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    if !google.buckets().contains(&bucket) {
        return error(
            StatusCode::NOT_FOUND,
            "The specified bucket does not exist.",
        );
    }
    let mut state = google.state.lock().unwrap();
    if state.objects.keys().any(|(b, _)| *b == bucket) {
        return error(
            StatusCode::CONFLICT,
            "The bucket you tried to delete is not empty.",
        );
    }
    state.buckets.remove(&bucket);
    drop(state);
    StatusCode::NO_CONTENT.into_response()
}

/// `buckets.testIamPermissions`: of the `permissions` asked (repeated), those
/// the caller holds on the bucket ([`Google::grant_bucket`]); the field is
/// absent when it holds none, as Google answers.
async fn test_permissions(
    State(google): Shared,
    Path(bucket): Path<String>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    headers: HeaderMap,
) -> Response {
    let Some(caller) = google.caller(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    };
    if let Some(met) = google.faults.answer(Asked::Permissions).await {
        return met;
    }
    let state = google.state.lock().unwrap();
    let held = state
        .grants
        .get(&(bucket, caller))
        .cloned()
        .unwrap_or_default();
    drop(state);
    let query = query.unwrap_or_default();
    let asked = url::form_urlencoded::parse(query.as_bytes()).filter(|(k, _)| k == "permissions");
    let permissions: Vec<_> = asked
        .map(|(_, v)| v.into_owned())
        .filter(|p| held.contains(p))
        .collect();
    let mut body = json!({"kind": "storage#testIamPermissionsResponse"});
    if !permissions.is_empty() {
        body["permissions"] = json!(permissions);
    }
    Json(body).into_response()
}
