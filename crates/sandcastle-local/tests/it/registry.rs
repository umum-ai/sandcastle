//! The local `Registry` against an in-process double of the OCI Distribution
//! API (v1.1) over plain HTTP on a local listener, keeping every repository
//! apart as registry:3.0.0 (distribution v3) does: a blob upload (POST, then
//! a monolithic PUT with `?digest=`, checked) links the blob in its
//! repository, and blobs answer only where they are linked; a manifest PUT
//! links the manifest (and its tag) in its repository, refused while a blob
//! it names is not linked there; manifests by digest or tag within their
//! repository; a manifest DELETE drops it with its tags and keeps its blobs;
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

/// Other files: another layer, the same empty config.
fn other_assets() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "<h1>another build</h1>\n").unwrap();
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

/// An image pushed by hand, as another tool would, under `tag` in `repo`:
/// its manifest's digest and its blobs' (layer, config).
async fn hand_push(address: &str, repo: &str, tag: &str, layer: &[u8]) -> (String, [String; 2]) {
    let http = &*HTTP;
    let config = br#"{"architecture":"amd64","os":"linux"}"#;
    for blob in [layer, &config[..]] {
        let r = http
            .post(format!("http://{address}/v2/{repo}/blobs/uploads/"))
            .send()
            .await
            .unwrap();
        let location = r.headers()["location"].to_str().unwrap().to_owned();
        let r = http
            .put(format!(
                "http://{address}{location}?digest={}",
                sha256(blob)
            ))
            .body(blob.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 201);
    }
    let manifest = serde_json::json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "config": {
            "mediaType": "application/vnd.oci.image.config.v1+json",
            "digest": sha256(config),
            "size": config.len(),
        },
        "layers": [{
            "mediaType": "application/vnd.oci.image.layer.v1.tar",
            "digest": sha256(layer),
            "size": layer.len(),
        }],
    });
    let bytes = serde_json::to_vec(&manifest).unwrap();
    let digest = sha256(&bytes);
    assert_eq!(put_manifest(address, repo, tag, bytes).await.0, 201);
    (digest, [sha256(layer), sha256(config)])
}

/// The requests since the last call, each checked to go to `repo` (the
/// version check aside); none at all fails.
fn took(double: &Shared, repo: &str) -> Vec<(String, String)> {
    let requests = std::mem::take(&mut double.lock().unwrap().requests);
    assert_ne!(requests, Vec::<(String, String)>::new());
    for (method, path) in &requests {
        assert!(
            path == "/v2/" || path.starts_with(&format!("/v2/{repo}/")),
            "{method} {path} is not in {repo}"
        );
    }
    requests
}

#[tokio::test]
async fn an_artifact_pushed_under_its_attempt_tag_is_found_by_it_and_pulled_by_digest() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let dir = assets();

    let digest = registry
        .push(INC, dir.path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    assert!(digest.starts_with("sha256:"), "{digest}");
    assert_eq!(
        registry.reference(INC, &digest),
        format!("{address}/{REPO}@{digest}")
    );
    {
        let double = double.lock().unwrap();
        // an OCI artifact: its manifest stored under its digest, typed as an asset bundle
        let (kind, manifest) = &double.repos[REPO].manifests[&digest];
        assert_eq!(kind, "application/vnd.oci.image.manifest.v1+json");
        let manifest: serde_json::Value = serde_json::from_slice(manifest).unwrap();
        assert_eq!(manifest["artifactType"], ARTIFACT_TYPE);
        assert_eq!(
            manifest["config"]["mediaType"],
            "application/vnd.oci.empty.v1+json"
        );
        assert_eq!(double.repos[REPO].tags[ATTEMPT], digest);
    }

    // found by the attempt's tag, with the digest the push gave
    assert_eq!(
        registry.find(INC, ATTEMPT).await.unwrap(),
        Some(digest.clone())
    );
    assert_eq!(registry.find(INC, OTHER_ATTEMPT).await.unwrap(), None);

    // pulled by digest: the same files
    let dest = tempfile::tempdir().unwrap();
    registry.pull(INC, &digest, dest.path()).await.unwrap();
    assert_eq!(files(dest.path()), files(dir.path()));
}

#[tokio::test]
async fn every_call_goes_to_the_repository_of_its_incarnation() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let dir = assets();
    let has = |requests: &[(String, String)], method: &str, what: &str| {
        let path = format!("/v2/{REPO}/{what}");
        assert!(
            requests.iter().any(|(m, p)| m == method && *p == path),
            "no {method} {path} in {requests:?}"
        );
    };

    let digest = registry
        .push(INC, dir.path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    let requests = took(&double, REPO);
    has(&requests, "POST", "blobs/uploads/");
    has(&requests, "PUT", &format!("manifests/{ATTEMPT}"));

    registry.find(INC, ATTEMPT).await.unwrap().unwrap();
    has(&took(&double, REPO), "GET", &format!("manifests/{ATTEMPT}"));

    let dest = tempfile::tempdir().unwrap();
    registry.pull(INC, &digest, dest.path()).await.unwrap();
    let requests = took(&double, REPO);
    has(&requests, "GET", &format!("manifests/{digest}"));
    assert!(
        requests
            .iter()
            .any(|(m, p)| m == "GET" && p.contains("/blobs/"))
    );

    assert!(registry.contains(INC, &digest).await.unwrap());
    let requests = took(&double, REPO);
    assert!(requests.iter().any(|(_, p)| p.ends_with(&digest)));

    let dest = tempfile::tempdir().unwrap();
    assert_eq!(registry.find("demo-2", ATTEMPT).await.unwrap(), None);
    assert!(!registry.contains("demo-2", &digest).await.unwrap());
    registry
        .pull("demo-2", &digest, dest.path())
        .await
        .unwrap_err();
    took(&double, "sandcastle/epic-a-i/demo-2");

    registry.delete(INC, &digest).await.unwrap();
    has(
        &took(&double, REPO),
        "DELETE",
        &format!("manifests/{digest}"),
    );
    registry.delete_blob(INC, &digest).await.unwrap();
    has(&took(&double, REPO), "DELETE", &format!("blobs/{digest}"));

    assert_eq!(
        registry.reference(INC, &digest),
        format!("{address}/sandcastle/epic-a-i/demo-1@{digest}")
    );
}

#[tokio::test]
async fn the_record_gets_the_layer_and_config_and_apart_the_manifest_before_the_first_upload() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address), "epic-a");
    let seen = Mutex::new(Vec::new());
    let record = |digests: &[String], manifest: &str| {
        let requests = double.lock().unwrap().requests.len();
        seen.lock()
            .unwrap()
            .push((digests.to_vec(), manifest.to_owned(), requests));
        anyhow::Ok(())
    };
    let digest = registry
        .push(INC, assets().path(), ATTEMPT, &record)
        .await
        .unwrap();

    let manifest = double.lock().unwrap().repos[REPO].manifests[&digest]
        .1
        .clone();
    let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    let layer = manifest["layers"][0]["digest"].as_str().unwrap().to_owned();
    let config = manifest["config"]["digest"].as_str().unwrap().to_owned();
    assert_eq!(config, sha256(b"{}"));
    // once, with exactly these two, and before any request
    assert_eq!(
        seen.into_inner().unwrap(),
        [(vec![layer, config], digest, 0)]
    );
}

#[tokio::test]
async fn a_blobs_callback_error_fails_the_push_with_no_request_at_all() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address), "epic-a");
    let refuse = |_: &[String], _: &str| anyhow::bail!("the blob record could not be written");
    let e = registry
        .push(INC, assets().path(), ATTEMPT, &refuse)
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("could not be written"), "{e:#}");
    let double = double.lock().unwrap();
    assert!(double.requests.is_empty(), "{:?}", double.requests);
    let stores_nothing = double.repos.is_empty() && double.store.is_empty();
    drop(double);
    assert!(stores_nothing);
}

#[tokio::test]
async fn an_incarnation_removal_leaves_none_of_its_artifacts_and_nothing_else() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let (dir, other) = (assets(), other_assets());
    let blobs = Mutex::default();
    let a = push(&registry, INC, dir.path(), ATTEMPT, &blobs).await;
    let b = push(&registry, INC, other.path(), OTHER_ATTEMPT, &blobs).await;
    let blobs = blobs.into_inner().unwrap();
    // two layers and the one empty config they share
    assert_eq!(blobs.len(), 3, "{blobs:?}");
    // another incarnation's artifact of the same files: the same digests
    let twin_blobs = Mutex::default();
    let twin = push(&registry, "demo-2", dir.path(), ATTEMPT, &twin_blobs).await;
    assert_eq!(twin, a);
    // content Sandcastle did not push: another repository, and another tag of this one
    let library = "library/site";
    let (hand, hand_blobs) = hand_push(&address, library, "latest", b"by hand").await;
    let (mine, mine_blobs) = hand_push(&address, REPO, "latest", b"by hand, here").await;

    remove(&registry, INC, &[&a, &b], &blobs).await.unwrap();

    for digest in [&a, &b] {
        assert_eq!(
            get(&address, REPO, &format!("manifests/{digest}")).await,
            404
        );
        assert!(!registry.contains(INC, digest).await.unwrap());
    }
    for tag in [ATTEMPT, OTHER_ATTEMPT] {
        assert_eq!(registry.find(INC, tag).await.unwrap(), None);
    }
    for digest in &blobs {
        assert_eq!(get(&address, REPO, &format!("blobs/{digest}")).await, 404);
    }

    let dest = tempfile::tempdir().unwrap();
    registry.pull("demo-2", &a, dest.path()).await.unwrap();
    assert_eq!(files(dest.path()), files(dir.path()));
    let repo = "sandcastle/epic-a-i/demo-2";
    assert_eq!(get(&address, repo, &format!("manifests/{a}")).await, 200);
    for digest in twin_blobs.into_inner().unwrap() {
        assert!(blobs.contains(&digest));
        assert_eq!(get(&address, repo, &format!("blobs/{digest}")).await, 200);
    }
    for (repo, tag, digest, blobs) in [
        (library, "latest", &hand, &hand_blobs),
        (REPO, "latest", &mine, &mine_blobs),
    ] {
        assert_eq!(get(&address, repo, &format!("manifests/{tag}")).await, 200);
        assert_eq!(
            get(&address, repo, &format!("manifests/{digest}")).await,
            200
        );
        for blob in blobs {
            assert_eq!(get(&address, repo, &format!("blobs/{blob}")).await, 200);
        }
    }
}

#[tokio::test]
async fn a_live_sweep_manifest_delete_leaves_another_artifact_of_the_repository_fully_pullable() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let (dir, other) = (assets(), other_assets());
    let blobs = Mutex::default();
    let a = push(&registry, INC, dir.path(), ATTEMPT, &blobs).await;
    let b = push(&registry, INC, other.path(), OTHER_ATTEMPT, &blobs).await;

    registry.delete(INC, &a).await.unwrap();
    assert!(!registry.contains(INC, &a).await.unwrap());
    assert_eq!(registry.find(INC, ATTEMPT).await.unwrap(), None);
    // a manifest delete deletes no blob: every one stays linked and fetchable
    for digest in blobs.into_inner().unwrap() {
        assert_eq!(get(&address, REPO, &format!("blobs/{digest}")).await, 200);
    }

    assert_eq!(
        registry.find(INC, OTHER_ATTEMPT).await.unwrap(),
        Some(b.clone())
    );
    let dest = tempfile::tempdir().unwrap();
    registry.pull(INC, &b, dest.path()).await.unwrap();
    assert_eq!(files(dest.path()), files(other.path()));
    let config = double.lock().unwrap().repos[REPO].manifests[&b].1.clone();
    let config: serde_json::Value = serde_json::from_slice(&config).unwrap();
    let config = config["config"]["digest"].as_str().unwrap().to_owned();
    assert_eq!(config, sha256(b"{}"));
    assert_eq!(get(&address, REPO, &format!("blobs/{config}")).await, 200);
}

/// Each round on its own registry, all at once: the adapter builds an HTTP
/// client per delete, ~10 ms each in a debug build.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_failing_at_any_one_request_and_repeated_whole_leaves_nothing() {
    let mut rounds = tokio::task::JoinSet::new();
    for fault in [Fault::Error, Fault::Silence] {
        // two manifests, then three blobs
        for n in 0..5 {
            rounds.spawn(interrupted_removal(fault, n));
        }
    }
    while let Some(round) = rounds.join_next().await {
        round.unwrap();
    }
}

/// A removal whose `n`-th request fails with `fault`, then repeated whole.
async fn interrupted_removal(fault: Fault, n: usize) {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let blobs = Mutex::default();
    let a = push(&registry, INC, assets().path(), ATTEMPT, &blobs).await;
    let b = push(&registry, INC, other_assets().path(), OTHER_ATTEMPT, &blobs).await;
    let blobs = blobs.into_inner().unwrap();
    {
        let mut double = double.lock().unwrap();
        let at = double.requests.len() + n;
        double.fail = Some((Trigger::Nth(at), fault));
    }

    remove(&registry, INC, &[&a, &b], &blobs)
        .await
        .expect_err(&format!("{fault:?} at {n}"));
    assert!(double.lock().unwrap().fail.is_none(), "{fault:?} at {n}");
    remove(&registry, INC, &[&a, &b], &blobs).await.unwrap();

    for digest in [&a, &b] {
        let got = get(&address, REPO, &format!("manifests/{digest}")).await;
        assert_eq!(got, 404, "{fault:?} at {n}");
    }
    for digest in &blobs {
        let got = get(&address, REPO, &format!("blobs/{digest}")).await;
        assert_eq!(got, 404, "{fault:?} at {n}");
    }
}

#[tokio::test]
async fn deleting_a_blob_twice_is_done_both_times() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let blobs = Mutex::default();
    let digest = push(&registry, INC, assets().path(), ATTEMPT, &blobs).await;
    registry.delete(INC, &digest).await.unwrap();
    let config = sha256(b"{}");

    registry.delete_blob(INC, &config).await.unwrap();
    registry.delete_blob(INC, &config).await.unwrap();
    // the registry answers the second one 404, which is done
    let (status, body) = raw(&address, Method::DELETE, REPO, &format!("blobs/{config}")).await;
    assert_eq!(status, 404);
    assert!(body.contains("BLOB_UNKNOWN"), "{body}");
    registry
        .delete_blob(INC, &format!("sha256:{}", "0".repeat(64)))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_layer_deleted_under_a_live_manifest_leaves_the_manifest_but_fails_its_pull() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let blobs = Mutex::default();
    let digest = push(&registry, INC, assets().path(), ATTEMPT, &blobs).await;
    let layer = blobs
        .into_inner()
        .unwrap()
        .into_iter()
        .find(|d| *d != sha256(b"{}"))
        .unwrap();

    registry.delete_blob(INC, &layer).await.unwrap();
    assert_eq!(
        get(&address, REPO, &format!("manifests/{digest}")).await,
        200
    );
    assert!(registry.contains(INC, &digest).await.unwrap());
    assert_eq!(get(&address, REPO, &format!("blobs/{layer}")).await, 404);
    let dest = tempfile::tempdir().unwrap();
    let e = format!(
        "{:#}",
        registry.pull(INC, &digest, dest.path()).await.unwrap_err()
    );
    assert!(e.contains(&digest), "{e}");
}

#[tokio::test]
async fn a_manifest_naming_a_blob_not_linked_in_its_repository_is_refused() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let digest = registry
        .push(INC, assets().path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    let manifest = double.lock().unwrap().repos[REPO].manifests[&digest]
        .1
        .clone();
    // its blobs are linked in demo-1 only
    let (status, body) =
        put_manifest(&address, "sandcastle/epic-a-i/demo-2", ATTEMPT, manifest).await;
    assert_eq!(status, 400);
    assert!(body.contains("MANIFEST_BLOB_UNKNOWN"), "{body}");
    assert!(!registry.contains("demo-2", &digest).await.unwrap());
}

/// Distribution commits the manifest and its tag before it answers: a push
/// whose answer is lost fails, and its attempt's tag finds the artifact by
/// the digest the failure names.
#[tokio::test]
async fn a_push_whose_answer_is_lost_is_found_by_its_tag_with_the_digest_it_named() {
    let (address, double) = registry().await;
    double.lock().unwrap().lose_manifest_answer = true;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let dir = assets();
    let e = format!(
        "{:#}",
        registry
            .push(INC, dir.path(), ATTEMPT, &no_record())
            .await
            .unwrap_err()
    );
    assert!(e.contains(&format!("the registry {address}")), "{e}");

    let digest = registry.find(INC, ATTEMPT).await.unwrap().expect("the tag");
    assert!(e.contains(&registry.reference(INC, &digest)), "{e}");
    let dest = tempfile::tempdir().unwrap();
    registry.pull(INC, &digest, dest.path()).await.unwrap();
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
        registry.pull(INC, &missing, dest.path()).await.unwrap_err()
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
async fn a_delete_sends_one_delete_of_the_manifest_by_digest_in_the_incarnation_repository() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address), "epic-a");
    let digest = registry
        .push(INC, assets().path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    double.lock().unwrap().requests.clear();

    registry.delete(INC, &digest).await.unwrap();
    assert_eq!(
        double.lock().unwrap().requests,
        [(
            "DELETE".to_owned(),
            format!("/v2/{REPO}/manifests/{digest}")
        )]
    );
}

#[tokio::test]
async fn a_deleted_artifact_is_not_found_pulled_or_contained() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address), "epic-a");
    let digest = registry
        .push(INC, assets().path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    assert!(registry.contains(INC, &digest).await.unwrap());

    registry.delete(INC, &digest).await.unwrap();
    assert_eq!(registry.find(INC, ATTEMPT).await.unwrap(), None);
    let dest = tempfile::tempdir().unwrap();
    registry.pull(INC, &digest, dest.path()).await.unwrap_err();
    assert!(!registry.contains(INC, &digest).await.unwrap());
}

#[tokio::test]
async fn deleting_an_absent_artifact_again_is_done() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address), "epic-a");
    let digest = registry
        .push(INC, assets().path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    registry.delete(INC, &digest).await.unwrap();
    registry.delete(INC, &digest).await.unwrap();
    registry
        .delete(INC, &format!("sha256:{}", "0".repeat(64)))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_refused_delete_fails_naming_the_digest_and_the_registry() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let digest = registry
        .push(INC, assets().path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    double.lock().unwrap().refuse_delete = Some(StatusCode::METHOD_NOT_ALLOWED);
    let e = format!("{:#}", registry.delete(INC, &digest).await.unwrap_err());
    assert!(e.contains(&registry.reference(INC, &digest)), "{e}");
    assert!(e.contains(&format!("the registry {address}")), "{e}");
    assert!(registry.contains(INC, &digest).await.unwrap());
}

#[tokio::test]
async fn a_failed_blob_delete_fails_naming_the_digest_and_the_registry() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    registry
        .push(INC, assets().path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    let config = sha256(b"{}");
    double.lock().unwrap().fail = Some((Trigger::Matches(Method::DELETE, "/blobs/"), Fault::Error));
    let e = format!(
        "{:#}",
        registry.delete_blob(INC, &config).await.unwrap_err()
    );
    assert!(e.contains(&registry.reference(INC, &config)), "{e}");
    assert!(e.contains(&format!("the registry {address}")), "{e}");
    assert_eq!(get(&address, REPO, &format!("blobs/{config}")).await, 200);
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
