//! The read side of a repository host's OCI distribution API (v2), as
//! Artifact Registry serves it at `https://<location>-docker.pkg.dev`; the
//! double serves each host under `/<host>`.
//!
//! Docker's token authentication, as Artifact Registry documents it: `/v2/`
//! answers 401 with a `WWW-Authenticate: Bearer` challenge naming the realm
//! of its token service (`/v2/token`) and the service (the host); the token
//! service gives a registry token for HTTP Basic credentials of the user
//! `oauth2accesstoken` and a Google access token as the password; every
//! other call needs `Authorization: Bearer <registry token>` granting pull
//! on its repository (the token's `scope=repository:<name>:pull`). Then, in
//! `/v2/<project>/<repository>/<package>/`: `manifests/<tag or digest>`
//! (GET, and HEAD) answers the manifest of a version published as an
//! artifact, with its `Content-Type` and `Docker-Content-Digest`, and
//! `blobs/<digest>` a blob that a manifest of the package names; anything
//! else is 404 with the spec's `MANIFEST_UNKNOWN` or `BLOB_UNKNOWN`. The
//! versions and tags are those of the REST API's ([`super`]): a version
//! deleted there is gone here.

use std::{collections::BTreeSet, sync::Arc};

use axum::{
    Json, Router,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Value, json};

use super::super::{Google, Shared, faults::Asked};

pub(super) fn routes() -> Router<Arc<Google>> {
    const PACKAGE: &str = "/{host}/v2/{project}/{repository}/{package}";
    Router::new()
        .route("/{host}/v2/", get(challenge))
        .route("/{host}/v2/token", get(token))
        .route(&format!("{PACKAGE}/manifests/{{reference}}"), get(manifest))
        .route(&format!("{PACKAGE}/blobs/{{digest}}"), get(blob))
}

/// The spec's error envelope.
fn oci_error(status: StatusCode, code: &str, message: &str) -> Response {
    let body = json!({"errors": [{"code": code, "message": message}]});
    (status, Json(body)).into_response()
}

fn unauthorized(host: &str, headers: &HeaderMap) -> Response {
    let at = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let realm = format!("http://{}/{host}/v2/token", at.unwrap_or_default());
    let challenge = format!("Bearer realm=\"{realm}\",service=\"{host}\"");
    let mut answer = oci_error(
        StatusCode::UNAUTHORIZED,
        "UNAUTHORIZED",
        "authentication required",
    );
    answer
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, challenge.parse().unwrap());
    answer
}

/// Whether the request carries a registry token the token service issued
/// for pulling `image` (`<project>/<repository>/<package>`).
fn registered(google: &Google, headers: &HeaderMap, image: &Image) -> bool {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok());
    let token = token.and_then(|h| h.strip_prefix("Bearer "));
    let name = format!("{}/{}/{}", image.project, image.repository, image.package);
    let state = google.artifacts.state.lock().unwrap();
    token.is_some_and(|t| {
        state
            .tokens
            .get(t)
            .is_some_and(|names| names.contains(&name))
    })
}

async fn challenge(
    State(google): Shared,
    Path(host): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Some(met) = google.faults.answer(Asked::Challenge).await {
        return met;
    }
    unauthorized(&host, &headers)
}

/// The repositories each `scope=repository:<name>:<actions>` of `query`
/// grants pull on, as Docker's token authentication scopes a token.
fn pulls(query: &str) -> BTreeSet<String> {
    let scopes = url::form_urlencoded::parse(query.as_bytes()).filter(|(k, _)| k == "scope");
    let named = scopes.filter_map(|(_, scope)| {
        let (name, actions) = scope.strip_prefix("repository:")?.rsplit_once(':')?;
        actions
            .split(',')
            .any(|a| a == "pull")
            .then(|| name.to_owned())
    });
    named.collect()
}

/// A registry token for `oauth2accesstoken` and a Google token the double
/// takes, granting pull on the repositories its `scope`s name, that Google
/// token recorded (`Artifacts::presented`).
async fn token(
    State(google): Shared,
    Path(host): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    if let Some(met) = google.faults.answer(Asked::RegistryToken).await {
        return met;
    }
    let query = query.unwrap_or_default();
    let service = url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == "service")
        .map(|(_, v)| v.into_owned());
    let basic = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok());
    let basic = basic.and_then(|h| h.strip_prefix("Basic "));
    let decoded = basic.and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok());
    let decoded = decoded
        .and_then(|d| String::from_utf8(d).ok())
        .unwrap_or_default();
    let presented = decoded
        .strip_prefix("oauth2accesstoken:")
        .filter(|t| google.takes(t));
    let service_ok = service.as_deref().is_none_or(|s| s == host);
    let Some(presented) = presented.filter(|_| service_ok) else {
        return oci_error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "invalid credentials",
        );
    };
    let mut state = google.artifacts.state.lock().unwrap();
    let token = format!("registry-{}", state.tokens.len() + 1);
    state.tokens.insert(token.clone(), pulls(&query));
    state.presented.push(presented.to_owned());
    drop(state);
    Json(json!({"token": token, "access_token": token, "expires_in": 3600})).into_response()
}

#[derive(Deserialize)]
struct Image {
    host: String,
    project: String,
    repository: String,
    package: String,
}

impl Image {
    fn image(&self) -> String {
        format!(
            "{}/{}/{}/{}",
            self.host, self.project, self.repository, self.package
        )
    }
}

#[derive(Deserialize)]
struct ManifestPath {
    #[serde(flatten)]
    package: Image,
    reference: String,
}

/// A manifest by tag or by digest (GET and HEAD).
async fn manifest(
    State(google): Shared,
    Path(p): Path<ManifestPath>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let asked = match (method, p.reference.starts_with("sha256:")) {
        (Method::HEAD, true) => Asked::Digest,
        (Method::HEAD, false) => Asked::Tag,
        _ => Asked::Manifest,
    };
    if let Some(met) = google.faults.answer(asked).await {
        return met;
    }
    if !registered(&google, &headers, &p.package) {
        return unauthorized(&p.package.host, &headers);
    }
    let image = p.package.image();
    let state = google.artifacts.state.lock().unwrap();
    let digest = if p.reference.starts_with("sha256:") {
        Some(p.reference.clone())
    } else {
        state.tags.get(&format!("{image}:{}", p.reference)).cloned()
    };
    let found = digest.and_then(|d| {
        let manifest = state.manifests.get(&format!("{image}@{d}"))?;
        Some((d, manifest.clone()))
    });
    drop(state);
    let Some((digest, manifest)) = found else {
        let message = format!("manifest unknown: {image}:{}", p.reference);
        return oci_error(StatusCode::NOT_FOUND, "MANIFEST_UNKNOWN", &message);
    };
    let kind = serde_json::from_slice::<Value>(&manifest).ok();
    let kind = kind.and_then(|m| m["mediaType"].as_str().map(str::to_owned));
    let headers = [
        (header::CONTENT_TYPE, kind.unwrap_or_default()),
        (
            header::HeaderName::from_static("docker-content-digest"),
            digest,
        ),
    ];
    (headers, manifest).into_response()
}

#[derive(Deserialize)]
struct BlobPath {
    #[serde(flatten)]
    package: Image,
    digest: String,
}

/// A blob that a manifest of the package names.
async fn blob(State(google): Shared, Path(p): Path<BlobPath>, headers: HeaderMap) -> Response {
    if let Some(met) = google.faults.answer(Asked::Blob).await {
        return met;
    }
    if !registered(&google, &headers, &p.package) {
        return unauthorized(&p.package.host, &headers);
    }
    let prefix = format!("{}@", p.package.image());
    let state = google.artifacts.state.lock().unwrap();
    let named = (state.manifests.iter())
        .filter(|(v, _)| v.starts_with(&prefix))
        .filter_map(|(_, m)| serde_json::from_slice::<Value>(m).ok())
        .any(|m| {
            let config = std::iter::once(&m["config"]);
            let layers = m["layers"].as_array().into_iter().flatten();
            config
                .chain(layers)
                .any(|d| d["digest"] == p.digest.as_str())
        });
    let bytes = state.blobs.get(&p.digest).filter(|_| named).cloned();
    drop(state);
    bytes.map_or_else(
        || {
            oci_error(
                StatusCode::NOT_FOUND,
                "BLOB_UNKNOWN",
                "blob unknown to registry",
            )
        },
        IntoResponse::into_response,
    )
}
