//! The local `Registry` against an in-process double of the OCI Distribution
//! API (v1.1) over plain HTTP on a local listener: blob uploads (POST, then a
//! monolithic PUT with `?digest=`, checked), blobs and manifests by digest,
//! manifests by tag, and the spec's error envelope (`BLOB_UNKNOWN`,
//! `MANIFEST_UNKNOWN`, `DIGEST_INVALID`) with 404 or 400; manifest HEAD and
//! DELETE by digest. Every request is recorded. No authentication,
//! as on the stand.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use sandcastle_core::providers::Registry;
use sandcastle_local::registry::{ARTIFACT_TYPE, OciRegistry};
use sha2::{Digest, Sha256};

#[derive(Default)]
struct Repos {
    blobs: BTreeMap<String, Vec<u8>>,
    /// digest → (media type, bytes)
    manifests: BTreeMap<String, (String, Vec<u8>)>,
    /// repository:tag → digest
    tags: BTreeMap<String, String>,
    uploads: u64,
    /// A manifest PUT stores the manifest and its tag, then closes the
    /// connection with no answer (as a registry whose answer is lost).
    lose_manifest_answer: bool,
    /// Every request so far: method, path.
    requests: Vec<(String, String)>,
    /// A manifest DELETE is refused with this status (`UNSUPPORTED`).
    refuse_delete: Option<StatusCode>,
}

type Shared = Arc<Mutex<Repos>>;

fn sha256(bytes: &[u8]) -> String {
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sha256:{hex}")
}

fn error(status: StatusCode, code: &str) -> Response {
    let body = format!(r#"{{"errors":[{{"code":"{code}","message":"{code}"}}]}}"#);
    (status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

async fn v2(
    State(repos): State<Shared>,
    method: Method,
    uri: Uri,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().strip_prefix("/v2/").unwrap_or_default();
    let mut repos = repos.lock().unwrap();
    repos
        .requests
        .push((method.to_string(), uri.path().to_owned()));
    if path.is_empty() {
        return (StatusCode::OK, "{}").into_response();
    }
    if let Some(name) = path.strip_suffix("/blobs/uploads/")
        && method == Method::POST
    {
        repos.uploads += 1;
        let location = format!("/v2/{name}/blobs/uploads/{}", repos.uploads);
        return (StatusCode::ACCEPTED, [(header::LOCATION, location)]).into_response();
    }
    if let Some((name, _)) = path.split_once("/blobs/uploads/")
        && method == Method::PUT
    {
        let Some(digest) = query.get("digest") else {
            return error(StatusCode::BAD_REQUEST, "DIGEST_INVALID");
        };
        if sha256(&body) != *digest {
            return error(StatusCode::BAD_REQUEST, "DIGEST_INVALID");
        }
        repos.blobs.insert(digest.clone(), body.to_vec());
        let location = format!("/v2/{name}/blobs/{digest}");
        return (StatusCode::CREATED, [(header::LOCATION, location)]).into_response();
    }
    if let Some((_, digest)) = path.rsplit_once("/blobs/") {
        return match repos.blobs.get(digest) {
            Some(blob) if method == Method::GET => (StatusCode::OK, blob.clone()).into_response(),
            Some(_) => StatusCode::OK.into_response(),
            None => error(StatusCode::NOT_FOUND, "BLOB_UNKNOWN"),
        };
    }
    let Some((name, reference)) = path.rsplit_once("/manifests/") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if method == Method::DELETE {
        if let Some(status) = repos.refuse_delete {
            return error(status, "UNSUPPORTED");
        }
        // the manifest and every tag of this repository naming it
        if repos.manifests.remove(reference).is_none() {
            return error(StatusCode::NOT_FOUND, "MANIFEST_UNKNOWN");
        }
        let prefix = format!("{name}:");
        repos
            .tags
            .retain(|tag, digest| !(tag.starts_with(&prefix) && digest == reference));
        return StatusCode::ACCEPTED.into_response();
    }
    if method == Method::PUT {
        let digest = sha256(&body);
        let kind = headers[header::CONTENT_TYPE].to_str().unwrap().to_owned();
        repos
            .manifests
            .insert(digest.clone(), (kind, body.to_vec()));
        if !reference.starts_with("sha256:") {
            repos
                .tags
                .insert(format!("{name}:{reference}"), digest.clone());
        }
        if repos.lose_manifest_answer {
            drop(repos);
            // ends the connection's task with no answer, and prints nothing
            std::panic::resume_unwind(Box::new("answer lost"));
        }
        let location = format!("/v2/{name}/manifests/{digest}");
        return (
            StatusCode::CREATED,
            [
                (header::LOCATION, location),
                (
                    header::HeaderName::from_static("docker-content-digest"),
                    digest,
                ),
            ],
        )
            .into_response();
    }
    let digest = match reference.starts_with("sha256:") {
        true => Some(reference.to_owned()),
        false => repos.tags.get(&format!("{name}:{reference}")).cloned(),
    };
    match digest.and_then(|d| repos.manifests.get(&d).map(|m| (d, m.clone()))) {
        Some((digest, (kind, bytes))) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, kind),
                (
                    header::HeaderName::from_static("docker-content-digest"),
                    digest,
                ),
            ],
            if method == Method::HEAD {
                Vec::new()
            } else {
                bytes
            },
        )
            .into_response(),
        None => error(StatusCode::NOT_FOUND, "MANIFEST_UNKNOWN"),
    }
}

/// The double, serving on a local port: its address and its content.
async fn registry() -> (String, Shared) {
    let repos = Shared::default();
    let app = Router::new().fallback(v2).with_state(repos.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (address, repos)
}

/// An address nobody listens on.
fn dead_address() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().to_string()
}

/// Every file under `dir`: its path, its bytes.
fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for entry in std::fs::read_dir(d).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                todo.push(path);
            } else {
                let name = path.strip_prefix(dir).unwrap().display().to_string();
                out.insert(name, std::fs::read(path).unwrap());
            }
        }
    }
    out
}

fn assets() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "<h1>site of demo-1</h1>\n").unwrap();
    std::fs::create_dir(dir.path().join("css")).unwrap();
    std::fs::write(dir.path().join("css/site.css"), "h1 { color: teal }\n").unwrap();
    dir
}

#[tokio::test]
async fn an_artifact_pushed_under_its_attempt_tag_is_found_by_it_and_pulled_by_digest() {
    let (address, repos) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let dir = assets();
    let attempt = "0123456789abcdef0123456789abcdef";

    let digest = registry.push(dir.path(), attempt).await.unwrap();
    assert!(digest.starts_with("sha256:"), "{digest}");
    assert_eq!(
        registry.reference(&digest),
        format!("{address}/sandcastle/epic-a-i/assets@{digest}")
    );
    {
        let repos = repos.lock().unwrap();
        // an OCI artifact: its manifest stored under its digest, typed as an asset bundle
        let (kind, manifest) = &repos.manifests[&digest];
        assert_eq!(kind, "application/vnd.oci.image.manifest.v1+json");
        let manifest: serde_json::Value = serde_json::from_slice(manifest).unwrap();
        assert_eq!(manifest["artifactType"], ARTIFACT_TYPE);
        assert_eq!(
            manifest["config"]["mediaType"],
            "application/vnd.oci.empty.v1+json"
        );
        assert_eq!(
            repos.tags[&format!("sandcastle/epic-a-i/assets:{attempt}")],
            digest
        );
    }

    // found by the attempt's tag, with the digest the push gave
    assert_eq!(registry.find(attempt).await.unwrap(), Some(digest.clone()));
    assert_eq!(
        registry
            .find("ffffffffffffffffffffffffffffffff")
            .await
            .unwrap(),
        None
    );

    // pulled by digest: the same files
    let dest = tempfile::tempdir().unwrap();
    registry.pull(&digest, dest.path()).await.unwrap();
    assert_eq!(files(dest.path()), files(dir.path()));
}

/// Distribution commits the manifest and its tag before it answers: a push
/// whose answer is lost fails, and its attempt's tag finds the artifact by
/// the digest the failure names.
#[tokio::test]
async fn a_push_whose_answer_is_lost_is_found_by_its_tag_with_the_digest_it_named() {
    let (address, repos) = registry().await;
    repos.lock().unwrap().lose_manifest_answer = true;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let dir = assets();
    let attempt = "0123456789abcdef0123456789abcdef";
    let e = format!(
        "{:#}",
        registry.push(dir.path(), attempt).await.unwrap_err()
    );
    assert!(e.contains(&format!("the registry {address}")), "{e}");

    let digest = registry.find(attempt).await.unwrap().expect("the tag");
    assert!(e.contains(&registry.reference(&digest)), "{e}");
    let dest = tempfile::tempdir().unwrap();
    registry.pull(&digest, dest.path()).await.unwrap();
    assert_eq!(files(dest.path()), files(dir.path()));
}

#[tokio::test]
async fn a_missing_digest_fails_its_pull_naming_the_digest_and_the_registry() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let missing = format!("sha256:{}", "0".repeat(64));
    let dest = tempfile::tempdir().unwrap();
    let e = format!(
        "{:#}",
        registry.pull(&missing, dest.path()).await.unwrap_err()
    );
    assert!(e.contains(&missing), "{e}");
    assert!(e.contains(&format!("the registry {address}")), "{e}");
    assert!(files(dest.path()).is_empty());
}

#[tokio::test]
async fn a_push_to_a_registry_that_does_not_answer_fails_naming_the_digest_and_the_registry() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    drop(listener);
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let dir = assets();
    let e = format!("{:#}", registry.push(dir.path(), "ab12").await.unwrap_err());
    assert!(e.contains("@sha256:"), "{e}");
    assert!(e.contains(&format!("the registry {address}")), "{e}");
    // the same files give the same artifact: the digest named is the one a push gives
    let (address, _) = self::registry().await;
    let up = OciRegistry::new(Some(address), "epic-a");
    let digest = up.push(dir.path(), "ab12").await.unwrap();
    assert!(e.contains(&digest), "{e}");
}

#[tokio::test]
async fn without_a_configured_registry_every_call_fails_saying_so() {
    let registry = OciRegistry::new(None, "epic-a");
    let dir = assets();
    let e = format!("{:#}", registry.push(dir.path(), "ab12").await.unwrap_err());
    assert!(
        e.contains("no registry is configured (cloud.local.registry)"),
        "{e}"
    );
    let e = format!("{:#}", registry.find("ab12").await.unwrap_err());
    assert!(e.contains("no registry is configured"), "{e}");
}

const ATTEMPT: &str = "0123456789abcdef0123456789abcdef";

#[tokio::test]
async fn a_delete_sends_one_delete_of_the_manifest_by_digest_in_the_instance_repository() {
    let (address, repos) = registry().await;
    let registry = OciRegistry::new(Some(address), "epic-a");
    let digest = registry.push(assets().path(), ATTEMPT).await.unwrap();
    repos.lock().unwrap().requests.clear();

    registry.delete(&digest).await.unwrap();
    assert_eq!(
        repos.lock().unwrap().requests,
        [(
            "DELETE".to_owned(),
            format!("/v2/sandcastle/epic-a-i/assets/manifests/{digest}")
        )]
    );
}

#[tokio::test]
async fn a_deleted_artifact_is_not_found_pulled_or_contained() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address), "epic-a");
    let digest = registry.push(assets().path(), ATTEMPT).await.unwrap();
    assert!(registry.contains(&digest).await.unwrap());

    registry.delete(&digest).await.unwrap();
    assert_eq!(registry.find(ATTEMPT).await.unwrap(), None);
    let dest = tempfile::tempdir().unwrap();
    registry.pull(&digest, dest.path()).await.unwrap_err();
    assert!(!registry.contains(&digest).await.unwrap());
}

#[tokio::test]
async fn deleting_an_absent_artifact_again_is_done() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address), "epic-a");
    let digest = registry.push(assets().path(), ATTEMPT).await.unwrap();
    registry.delete(&digest).await.unwrap();
    registry.delete(&digest).await.unwrap();
    registry
        .delete(&format!("sha256:{}", "0".repeat(64)))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_refused_delete_fails_naming_the_digest_and_the_registry() {
    let (address, repos) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let digest = registry.push(assets().path(), ATTEMPT).await.unwrap();
    repos.lock().unwrap().refuse_delete = Some(StatusCode::METHOD_NOT_ALLOWED);
    let e = format!("{:#}", registry.delete(&digest).await.unwrap_err());
    assert!(e.contains(&registry.reference(&digest)), "{e}");
    assert!(e.contains(&format!("the registry {address}")), "{e}");
    assert!(registry.contains(&digest).await.unwrap());
}

#[tokio::test]
async fn a_delete_to_a_registry_that_does_not_answer_fails_naming_the_digest_and_the_registry() {
    let address = dead_address();
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let digest = format!("sha256:{}", "1".repeat(64));
    let e = format!("{:#}", registry.delete(&digest).await.unwrap_err());
    assert!(e.contains(&registry.reference(&digest)), "{e}");
    assert!(e.contains(&format!("the registry {address}")), "{e}");
}

#[tokio::test]
async fn contains_with_a_registry_that_does_not_answer_is_an_error_never_false() {
    let address = dead_address();
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let digest = format!("sha256:{}", "1".repeat(64));
    let e = format!("{:#}", registry.contains(&digest).await.unwrap_err());
    assert!(e.contains(&registry.reference(&digest)), "{e}");
    assert!(e.contains(&format!("the registry {address}")), "{e}");
}
