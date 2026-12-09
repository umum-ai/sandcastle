//! The local `Registry` against an in-process double of the OCI Distribution
//! API (v1.1) over plain HTTP on a local listener, keeping every repository
//! apart as registry:3.0.0 (distribution v3) does: a blob upload (POST, then
//! a monolithic PUT with `?digest=`, checked) links the blob in its
//! repository, and blobs answer only where they are linked; a manifest PUT
//! links the manifest (and its tag) in its repository, refused while a blob
//! it names is not linked there; manifests by digest or tag within their
//! repository; a manifest DELETE by digest drops it with its tags and keeps
//! its blobs, by tag the tag alone;
//! a blob DELETE unlinks it in its repository only (the bytes stay, as until
//! a garbage collection). The spec's error envelope (`BLOB_UNKNOWN`,
//! `MANIFEST_UNKNOWN`, `MANIFEST_BLOB_UNKNOWN`, `DIGEST_INVALID`) with 404 or
//! 400. Every request is recorded, and any one can be made to fail. No
//! authentication, as on the stand.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    path::Path,
    sync::{Arc, LazyLock, Mutex},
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

mod push;
mod removal;

/// One repository: what is linked in it.
#[derive(Default)]
struct Repo {
    blobs: BTreeSet<String>,
    /// digest → (media type, bytes)
    manifests: BTreeMap<String, (String, Vec<u8>)>,
    /// tag → digest
    tags: BTreeMap<String, String>,
}

/// How the request made to fail fails; either way it does nothing.
#[derive(Clone, Copy, Debug)]
enum Fault {
    /// 500 `UNKNOWN`
    Error,
    /// the connection closed with no answer
    Silence,
}

/// Which request fails, once.
enum Trigger {
    /// the request of this index in the log
    Nth(usize),
    /// the next one of this method whose path contains this
    Matches(Method, &'static str),
}

#[derive(Default)]
struct Double {
    /// The bytes of every blob ever uploaded, by digest, linked or not.
    store: BTreeMap<String, Vec<u8>>,
    /// repository → its links
    repos: BTreeMap<String, Repo>,
    uploads: u64,
    /// A manifest PUT stores the manifest and its tag, then closes the
    /// connection with no answer (as a registry whose answer is lost).
    lose_manifest_answer: bool,
    /// Every request so far: method, path.
    requests: Vec<(String, String)>,
    /// A manifest DELETE is refused with this status (`UNSUPPORTED`).
    refuse_delete: Option<StatusCode>,
    /// The one request to fail, and how.
    fail: Option<(Trigger, Fault)>,
}

type Shared = Arc<Mutex<Double>>;

fn sha256(bytes: &[u8]) -> String {
    let hex = Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
    format!("sha256:{hex}")
}

fn error(status: StatusCode, code: &str) -> Response {
    let body = format!(r#"{{"errors":[{{"code":"{code}","message":"{code}"}}]}}"#);
    (status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

/// Ends the connection's task with no answer, and prints nothing.
fn no_answer() -> ! {
    std::panic::resume_unwind(Box::new("no answer"))
}

/// The end of a blob upload (`PUT`): the body stored and linked in `name` under its digest.
fn finish_upload(
    d: &mut Double,
    name: &str,
    query: &BTreeMap<String, String>,
    body: &Bytes,
) -> Response {
    let Some(digest) = query.get("digest") else {
        return error(StatusCode::BAD_REQUEST, "DIGEST_INVALID");
    };
    if sha256(body) != *digest {
        return error(StatusCode::BAD_REQUEST, "DIGEST_INVALID");
    }
    d.store.insert(digest.clone(), body.to_vec());
    let repo = d.repos.entry(name.to_owned()).or_default();
    repo.blobs.insert(digest.clone());
    let location = format!("/v2/{name}/blobs/{digest}");
    (StatusCode::CREATED, [(header::LOCATION, location)]).into_response()
}

/// A request for a blob of `name`: refused unless linked there.
fn blob(d: &mut Double, name: &str, digest: &str, method: &Method) -> Response {
    let repo = d.repos.entry(name.to_owned()).or_default();
    if !repo.blobs.contains(digest) {
        return error(StatusCode::NOT_FOUND, "BLOB_UNKNOWN");
    }
    match *method {
        Method::DELETE => {
            repo.blobs.remove(digest);
            StatusCode::ACCEPTED.into_response()
        }
        Method::GET => (StatusCode::OK, d.store[digest].clone()).into_response(),
        _ => StatusCode::OK.into_response(),
    }
}

/// A `GET` or `HEAD` of the manifest `reference` (a digest or a tag) of `repo`.
fn read_manifest(repo: &Repo, method: &Method, reference: &str) -> Response {
    let digest = if reference.starts_with("sha256:") {
        Some(reference.to_owned())
    } else {
        repo.tags.get(reference).cloned()
    };
    match digest.and_then(|d| repo.manifests.get(&d).map(|m| (d, m.clone()))) {
        Some((digest, (kind, bytes))) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, kind),
                (
                    header::HeaderName::from_static("docker-content-digest"),
                    digest,
                ),
            ],
            if *method == Method::HEAD {
                Vec::new()
            } else {
                bytes
            },
        )
            .into_response(),
        None => error(StatusCode::NOT_FOUND, "MANIFEST_UNKNOWN"),
    }
}

async fn v2(
    State(double): State<Shared>,
    method: Method,
    uri: Uri,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().strip_prefix("/v2/").unwrap_or_default();
    let mut guard = double.lock().unwrap();
    let d = &mut *guard;
    d.requests.push((method.to_string(), uri.path().to_owned()));
    let fires = match &d.fail {
        Some((Trigger::Nth(n), _)) => *n == d.requests.len() - 1,
        Some((Trigger::Matches(m, part), _)) => *m == method && uri.path().contains(part),
        None => false,
    };
    if fires {
        let (_, fault) = d.fail.take().unwrap();
        drop(guard);
        match fault {
            Fault::Error => return error(StatusCode::INTERNAL_SERVER_ERROR, "UNKNOWN"),
            Fault::Silence => no_answer(),
        }
    }
    if path.is_empty() {
        return (StatusCode::OK, "{}").into_response();
    }
    if let Some(name) = path.strip_suffix("/blobs/uploads/")
        && method == Method::POST
    {
        d.uploads += 1;
        let location = format!("/v2/{name}/blobs/uploads/{}", d.uploads);
        return (StatusCode::ACCEPTED, [(header::LOCATION, location)]).into_response();
    }
    if let Some((name, _)) = path.split_once("/blobs/uploads/")
        && method == Method::PUT
    {
        return finish_upload(d, name, &query, &body);
    }
    if let Some((name, digest)) = path.rsplit_once("/blobs/") {
        return blob(d, name, digest, &method);
    }
    let Some((name, reference)) = path.rsplit_once("/manifests/") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let repo = d.repos.entry(name.to_owned()).or_default();
    if method == Method::DELETE {
        if let Some(status) = d.refuse_delete {
            return error(status, "UNSUPPORTED");
        }
        // by name, `registry:3` removes the tag alone; its manifest stays
        if !reference.starts_with("sha256:") {
            return match repo.tags.remove(reference) {
                Some(_) => StatusCode::ACCEPTED.into_response(),
                None => error(StatusCode::NOT_FOUND, "MANIFEST_UNKNOWN"),
            };
        }
        // the manifest and every tag of this repository naming it; its blobs stay
        if repo.manifests.remove(reference).is_none() {
            return error(StatusCode::NOT_FOUND, "MANIFEST_UNKNOWN");
        }
        repo.tags.retain(|_, digest| digest != reference);
        return StatusCode::ACCEPTED.into_response();
    }
    if method == Method::PUT {
        let manifest: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let layers = manifest["layers"].as_array().unwrap();
        let named = layers.iter().chain([&manifest["config"]]);
        if named
            .into_iter()
            .any(|b| !repo.blobs.contains(b["digest"].as_str().unwrap()))
        {
            return error(StatusCode::BAD_REQUEST, "MANIFEST_BLOB_UNKNOWN");
        }
        let digest = sha256(&body);
        let kind = headers[header::CONTENT_TYPE].to_str().unwrap().to_owned();
        repo.manifests.insert(digest.clone(), (kind, body.to_vec()));
        if !reference.starts_with("sha256:") {
            repo.tags.insert(reference.to_owned(), digest.clone());
        }
        if d.lose_manifest_answer {
            drop(guard);
            no_answer();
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
    read_manifest(repo, &method, reference)
}

/// The double, serving on a local port: its address and its content.
async fn registry() -> (String, Shared) {
    let double = Shared::default();
    let app = Router::new().fallback(v2).with_state(double.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (address, double)
}

/// An address no registry answers on.
fn dead_address() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    // Held, so no other test's server can take the port; each connection is closed unanswered.
    std::thread::spawn(move || listener.incoming().for_each(drop));
    address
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

const INC: &str = "demo-1";
/// The repository of `INC` under the instance `epic-a`.
const REPO: &str = "sandcastle/epic-a-i/demo-1";
const ATTEMPT: &str = "0123456789abcdef0123456789abcdef";
const OTHER_ATTEMPT: &str = "fedcba9876543210fedcba9876543210";

/// A record callback that records nothing.
fn no_record() -> impl Fn(&[String], &str) -> anyhow::Result<()> {
    |_, _| Ok(())
}

/// Pushes `dir` into `inc` under `tag`, adding the blobs the push names to
/// `blobs`, as the core records them.
async fn push(
    registry: &OciRegistry,
    inc: &str,
    dir: &Path,
    tag: &str,
    blobs: &Mutex<BTreeSet<String>>,
) -> String {
    let record = |digests: &[String], _: &str| {
        blobs.lock().unwrap().extend(digests.iter().cloned());
        anyhow::Ok(())
    };
    registry.push(inc, dir, tag, &record).await.unwrap()
}

/// An incarnation's removal as the core does it: each manifest, then each
/// recorded blob; the first failure ends it.
async fn remove(
    registry: &OciRegistry,
    inc: &str,
    manifests: &[&String],
    blobs: &BTreeSet<String>,
) -> anyhow::Result<()> {
    for digest in manifests {
        registry.delete(inc, digest).await?;
    }
    for digest in blobs {
        registry.delete_blob(inc, digest).await?;
    }
    Ok(())
}

/// One client for every plain request (building one takes ~10 ms in a debug
/// build), keeping no connection: each test has its own runtime.
static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .build()
        .unwrap()
});

/// The status of a plain request to `/v2/<repo>/<what>`, and its body.
async fn raw(address: &str, method: Method, repo: &str, what: &str) -> (u16, String) {
    let url = format!("http://{address}/v2/{repo}/{what}");
    let r = HTTP.request(method, url).send().await.unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

async fn get(address: &str, repo: &str, what: &str) -> u16 {
    raw(address, Method::GET, repo, what).await.0
}

/// PUTs the manifest `bytes` under `tag` in `repo`: the status and body.
async fn put_manifest(address: &str, repo: &str, tag: &str, bytes: Vec<u8>) -> (u16, String) {
    let r = HTTP
        .put(format!("http://{address}/v2/{repo}/manifests/{tag}"))
        .header("content-type", "application/vnd.oci.image.manifest.v1+json")
        .body(bytes)
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

#[tokio::test]
async fn a_missing_digest_fails_its_pull_naming_the_digest_and_the_registry() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let missing = format!("sha256:{}", "0".repeat(64));
    let dest = tempfile::tempdir().unwrap();
    let e = format!(
        "{:#}",
        sandcastle_core::assets::pull_into(&registry, INC, &missing, dest.path())
            .await
            .unwrap_err()
    );
    assert!(e.contains(&missing), "{e}");
    assert!(e.contains(&format!("the registry {address}")), "{e}");
    assert!(files(dest.path()).is_empty());
}

#[tokio::test]
async fn a_push_to_a_registry_that_does_not_answer_fails_naming_the_digest_and_the_registry() {
    let address = dead_address();
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let dir = assets();
    let e = format!(
        "{:#}",
        registry
            .push(INC, dir.path(), "ab12", &no_record())
            .await
            .unwrap_err()
    );
    assert!(e.contains(&format!("{REPO}@sha256:")), "{e}");
    assert!(e.contains(&format!("the registry {address}")), "{e}");
    // the same files give the same artifact: the digest named is the one a push gives
    let (address, _) = self::registry().await;
    let up = OciRegistry::new(Some(address), "epic-a");
    let digest = up
        .push(INC, dir.path(), "ab12", &no_record())
        .await
        .unwrap();
    assert!(e.contains(&digest), "{e}");
}

#[tokio::test]
async fn without_a_configured_registry_every_call_fails_saying_so() {
    let registry = OciRegistry::new(None, "epic-a");
    let dir = assets();
    let e = format!(
        "{:#}",
        registry
            .push(INC, dir.path(), "ab12", &no_record())
            .await
            .unwrap_err()
    );
    assert!(
        e.contains("no registry is configured (cloud.local.registry)"),
        "{e}"
    );
    let e = format!("{:#}", registry.find(INC, "ab12").await.unwrap_err());
    assert!(e.contains("no registry is configured"), "{e}");
}

#[tokio::test]
async fn a_delete_to_a_registry_that_does_not_answer_fails_naming_the_digest_and_the_registry() {
    let address = dead_address();
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let digest = format!("sha256:{}", "1".repeat(64));
    for e in [
        registry.delete(INC, &digest).await.unwrap_err(),
        registry.delete_blob(INC, &digest).await.unwrap_err(),
    ] {
        let e = format!("{e:#}");
        assert!(e.contains(&registry.reference(INC, &digest)), "{e}");
        assert!(e.contains(&format!("the registry {address}")), "{e}");
    }
}

#[tokio::test]
async fn contains_with_a_registry_that_does_not_answer_is_an_error_never_false() {
    let address = dead_address();
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let digest = format!("sha256:{}", "1".repeat(64));
    let e = format!("{:#}", registry.contains(INC, &digest).await.unwrap_err());
    assert!(e.contains(&registry.reference(INC, &digest)), "{e}");
    assert!(e.contains(&format!("the registry {address}")), "{e}");
}
