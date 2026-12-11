//! Cloud Build's builds (API v1): `projects.locations.builds.create`, `get`
//! and `list` (by `filter=tags="<tag>"`), and the test side's view of them.
//!
//! A create is refused (400) when it names a `serviceAccount` and says
//! nowhere where its logs go (`logsBucket`, `options.logging`
//! `CLOUD_LOGGING_ONLY` or `NONE`, or
//! `options.defaultLogsBucketBehavior` `REGIONAL_USER_OWNED_BUCKET`), or when
//! its `source.storageSource` object is not in the storage double at the
//! generation it names. A build is `QUEUED`, and `SUCCESS` at the next get
//! unless the test holds it (then `WORKING` until [`Builds::finish`]); a
//! successful build pushes each of its `images` with a digest of its
//! source's bytes and its steps' args, into the Artifact Registry double.
//! A build that ends sets each step's `status` (Google sets them only at
//! the build's end): `SUCCESS` for all of a successful one; a failed one's
//! failing step `FAILURE` (the step whose `id` the test fails with
//! [`Builds::fail_step`], which ends the build `FAILURE` at its next get,
//! else its last step), those before it `SUCCESS`, those after it none.
//! A create answers
//! `403 PERMISSION_DENIED` while the test denies it ([`Builds::deny`]), as
//! Google answers a caller without `cloudbuild.builds.create`: no build is
//! made. A list is one page, or an empty one that names the page the builds
//! are on ([`Builds::search`]): that page's token answers the same filter
//! alone.
//!
//! Not Google's documented behaviour but the test's: a build holding the
//! asset publishing step (its `id` is `build::PUBLISH`, its last arg the
//! destination) that ends `SUCCESS` publishes into the Artifact Registry
//! double, at that destination, an asset bundle matching `publish.sh` (an
//! empty config, one gzipped tar, `application/vnd.sandcastle.assets.v1`)
//! of the files the test gave for the build's `--target` stage
//! ([`Builds::export`]; none: no files). The double knows nothing else of
//! that step, and runs no script.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Google, Shared, artifacts::Artifacts, error, faults::Asked};

/// The double's builds.
pub struct Builds {
    state: Mutex<Inner>,
    /// Where a successful build pushes its images.
    artifacts: Arc<Artifacts>,
}

#[derive(Default)]
struct Inner {
    /// Each build in the order it was created: the resource, its digest, and
    /// whether it waits for [`Builds::finish`].
    builds: Vec<(Value, String, bool)>,
    /// Whether builds created from now on wait for [`Builds::finish`].
    hold: bool,
    pushed: BTreeMap<String, String>,
    /// The ids of the steps that fail ([`Builds::fail_step`]).
    failing: BTreeSet<String>,
    /// Whether creates answer 403 ([`Builds::deny`]).
    denied: bool,
    /// Whether a list's first page is empty ([`Builds::search`]).
    search: bool,
    /// What a stage exports, by its name: its files and its symbolic links
    /// (path, target).
    exports: BTreeMap<String, Export>,
}

/// The files (path, contents) and symbolic links (path, target) a stage
/// exports.
type Export = (Vec<(String, Vec<u8>)>, Vec<(String, String)>);

/// What a stage the test gave nothing for exports.
static EMPTY_EXPORT: Export = (Vec::new(), Vec::new());

/// The gzipped tar of `export`: its files, then its links.
fn tar_of((files, links): &Export) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    for (path, bytes) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, path, &bytes[..])
            .expect("a tar in memory");
    }
    for (path, target) in links {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        tar.append_link(&mut header, path, target)
            .expect("a tar in memory");
    }
    tar.into_inner()
        .and_then(flate2::write::GzEncoder::finish)
        .expect("a tar in memory")
}

impl Inner {
    /// Ends the build at `at` with `status`: a success pushes its images
    /// into `artifacts`.
    fn end(&mut self, at: usize, status: &str, artifacts: &Artifacts) {
        let (build, digest, _) = &mut self.builds[at];
        build["status"] = json!(status);
        let steps = build["steps"]
            .as_array_mut()
            .map_or(&mut [][..], Vec::as_mut_slice);
        let failing = steps
            .iter()
            .position(|s| s["id"].as_str().is_some_and(|id| self.failing.contains(id)));
        let failed =
            (status != "SUCCESS").then(|| failing.unwrap_or_else(|| steps.len().saturating_sub(1)));
        for (n, step) in steps.iter_mut().enumerate() {
            match failed {
                Some(f) if n == f => step["status"] = json!("FAILURE"),
                Some(f) if n > f => {}
                _ => step["status"] = json!("SUCCESS"),
            }
        }
        if let Some(f) = failed {
            build["statusDetail"] = json!(format!(
                "Build step failure: build step {f} \"{}\" failed: step exited with non-zero status: 1",
                build["steps"][f]["name"].as_str().unwrap_or_default()
            ));
            return;
        }
        let images: Vec<String> = build["images"].as_array().map_or_else(Vec::new, |images| {
            let names = images.iter().filter_map(Value::as_str);
            names.map(String::from).collect()
        });
        let results = images
            .iter()
            .map(|name| json!({"name": name, "digest": digest}));
        build["results"] = json!({"images": results.collect::<Vec<_>>()});
        for name in images {
            artifacts.push(&name, digest);
            self.pushed.insert(name, digest.clone());
        }
        let steps = build["steps"].as_array().cloned().unwrap_or_default();
        let publish = steps.iter().find(|s| s["id"] == crate::build::PUBLISH);
        let destination = publish.and_then(|s| s["args"].as_array()?.last()?.as_str());
        let Some(destination) = destination else {
            return;
        };
        // the `docker build` step's, whichever steps come before it
        let args = steps.iter().filter_map(|s| s["args"].as_array()).flatten();
        let target = args.skip_while(|a| *a != "--target").nth(1);
        let export = target
            .and_then(Value::as_str)
            .and_then(|t| self.exports.get(t));
        let made = sandcastle_core::assets::artifact(tar_of(export.unwrap_or(&EMPTY_EXPORT)));
        let blobs = vec![
            (made.layer_digest, made.layer),
            (made.config_digest, sandcastle_core::assets::EMPTY.to_vec()),
        ];
        artifacts.publish(destination, made.manifest, blobs);
    }
}

impl Builds {
    pub(super) fn new(artifacts: Arc<Artifacts>) -> Self {
        Self {
            state: Mutex::default(),
            artifacts,
        }
    }

    /// Every build created, as the API shows it, in the order they were
    /// created.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn builds(&self) -> Vec<Value> {
        let state = self.state.lock().unwrap();
        state.builds.iter().map(|(b, _, _)| b.clone()).collect()
    }

    /// What the stage `target` exports from now on: `files` (path, text) and
    /// symbolic `links` (path, target), which a successful build with the
    /// asset publishing step publishes.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn export(&self, target: &str, files: &[(&str, &str)], links: &[(&str, &str)]) {
        let own = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(a, b)| ((*a).into(), (*b).into()))
                .collect()
        };
        let files = own(files).into_iter().map(|(p, t)| (p, t.into_bytes()));
        let export = (files.collect(), own(links));
        self.state
            .lock()
            .unwrap()
            .exports
            .insert(target.into(), export);
    }

    /// Builds created from now on stay `QUEUED` until [`Builds::finish`].
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn hold_builds(&self) {
        self.state.lock().unwrap().hold = true;
    }

    /// Builds holding a step of `id` end `FAILURE` at that step from now
    /// on, at their next get (not held).
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn fail_step(&self, id: &str) {
        self.state.lock().unwrap().failing.insert(id.into());
    }

    /// Creates from now on answer `403 PERMISSION_DENIED`, making nothing.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn deny(&self) {
        self.state.lock().unwrap().denied = true;
    }

    /// From now on the first page of every list is empty and names the next,
    /// the one its builds are on.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn search(&self) {
        self.state.lock().unwrap().search = true;
    }

    /// Ends the build `id` with `status` (`SUCCESS`, `FAILURE`, …).
    ///
    /// # Panics
    ///
    /// When there is no build `id`, or the lock on the double's state is
    /// poisoned.
    pub fn finish(&self, id: &str, status: &str) {
        let mut state = self.state.lock().unwrap();
        let at = state.builds.iter().position(|(b, _, _)| b["id"] == id);
        state.end(at.expect("a build of that id"), status, &self.artifacts);
    }

    /// The images pushed, by tag: their digests.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn pushed(&self) -> BTreeMap<String, String> {
        self.state.lock().unwrap().pushed.clone()
    }
}

pub(super) fn routes() -> Router<Arc<Google>> {
    Router::new()
        .route(
            "/v1/projects/{project}/locations/{location}/builds",
            get(list).post(create),
        )
        .route(
            "/v1/projects/{project}/locations/{location}/builds/{id}",
            get(read),
        )
}

fn sha256(parts: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part);
    }
    let hex = hash.finalize().iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    });
    format!("sha256:{hex}")
}

/// Where a build that runs as a given `serviceAccount` sends its logs, as
/// Cloud Build requires one.
fn logs_go_somewhere(build: &Value) -> bool {
    let options = &build["options"];
    build["logsBucket"].as_str().is_some_and(|b| !b.is_empty())
        || matches!(
            options["logging"].as_str(),
            Some("CLOUD_LOGGING_ONLY" | "NONE")
        )
        || options["defaultLogsBucketBehavior"] == "REGIONAL_USER_OWNED_BUCKET"
}

async fn create(
    State(google): Shared,
    Path((project, location)): Path<(String, String)>,
    headers: HeaderMap,
    Json(mut build): Json<Value>,
) -> Response {
    if let Some(met) = google.faults.answer(Asked::CreateBuild).await {
        return met;
    }
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    if google.build.state.lock().unwrap().denied {
        return error(StatusCode::FORBIDDEN, "The caller does not have permission");
    }
    if build["serviceAccount"].is_string() && !logs_go_somewhere(&build) {
        return error(
            StatusCode::BAD_REQUEST,
            "if 'build.service_account' is specified, the build must either (a) specify \
             'build.logs_bucket', (b) use the REGIONAL_USER_OWNED_BUCKET \
             build.options.default_logs_bucket_behavior option, or (c) use either \
             CLOUD_LOGGING_ONLY / NONE logging options",
        );
    }
    // `StorageSource.generation`: an int64 (a JSON string); the latest when
    // omitted
    let source = &build["source"]["storageSource"];
    let (bucket, object) = (source["bucket"].as_str(), source["object"].as_str());
    let found = bucket.zip(object).and_then(|(b, o)| google.object(b, o));
    let want = source["generation"].as_str().map(str::parse::<u64>);
    let bytes = match (found, want) {
        (Some((_, bytes)), None) => bytes,
        (Some((generation, bytes)), Some(Ok(want))) if want == generation => bytes,
        _ => {
            let message = format!("the source object {source} is not there");
            return error(StatusCode::BAD_REQUEST, &message);
        }
    };
    let mut parts: Vec<&[u8]> = vec![&bytes];
    let steps = build["steps"].as_array().map_or(&[][..], Vec::as_slice);
    let args = steps.iter().filter_map(|s| s["args"].as_array()).flatten();
    parts.extend(args.filter_map(Value::as_str).map(str::as_bytes));
    let digest = sha256(&parts);
    let mut state = google.build.state.lock().unwrap();
    let id = format!("{:08x}-0000-4000-8000-000000000000", state.builds.len() + 1);
    build["id"] = json!(id);
    build["name"] = json!(format!(
        "projects/{project}/locations/{location}/builds/{id}"
    ));
    build["projectId"] = json!(project);
    build["status"] = json!("QUEUED");
    build["logUrl"] = json!(format!(
        "https://console.cloud.google.com/cloud-build/builds;region={location}/{id}?project={project}"
    ));
    let hold = state.hold;
    state.builds.push((build.clone(), digest, hold));
    drop(state);
    let metadata = json!({
        "@type": "type.googleapis.com/google.devtools.cloudbuild.v1.BuildOperationMetadata",
        "build": build,
    });
    let name = format!("projects/{project}/locations/{location}/operations/op-{id}");
    Json(json!({"name": name, "metadata": metadata})).into_response()
}

/// A build `QUEUED` ends `SUCCESS` here, or is `WORKING` while held.
async fn read(
    State(google): Shared,
    Path((project, location, id)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Some(met) = google.faults.answer(Asked::Build).await {
        return met;
    }
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let name = format!("projects/{project}/locations/{location}/builds/{id}");
    let mut state = google.build.state.lock().unwrap();
    let Some(at) = state.builds.iter().position(|(b, _, _)| b["name"] == name) else {
        return error(StatusCode::NOT_FOUND, "Requested entity was not found.");
    };
    let Inner {
        builds, failing, ..
    } = &mut *state;
    let (build, _, held) = &mut builds[at];
    if build["status"] == "QUEUED" && *held {
        build["status"] = json!("WORKING");
    } else if build["status"] == "QUEUED" {
        let steps = build["steps"].as_array().map_or(&[][..], Vec::as_slice);
        let mut ids = steps.iter().filter_map(|s| s["id"].as_str());
        let fails = ids.any(|id| failing.contains(id));
        let status = if fails { "FAILURE" } else { "SUCCESS" };
        state.end(at, status, &google.build.artifacts);
    }
    let build = state.builds[at].0.clone();
    drop(state);
    Json(build).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listing {
    filter: Option<String>,
    page_token: Option<String>,
}

/// The builds of the location, newest first, those tagged `<tag>` when the
/// filter is `tags="<tag>"` (the only filter the double knows).
async fn list(
    State(google): Shared,
    Path((project, location)): Path<(String, String)>,
    Query(q): Query<Listing>,
    headers: HeaderMap,
) -> Response {
    let asked = if q.page_token.is_none() {
        Asked::Builds
    } else {
        Asked::MoreBuilds
    };
    if let Some(met) = google.faults.answer(asked).await {
        return met;
    }
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let tag = match q.filter.as_deref() {
        None => None,
        Some(f) => match f.strip_prefix("tags=\"").and_then(|t| t.strip_suffix('"')) {
            Some(tag) => Some(json!(tag)),
            None => return error(StatusCode::BAD_REQUEST, "Invalid filter"),
        },
    };
    let parent = format!("projects/{project}/locations/{location}/builds/");
    // the token of the page after an empty one, good for this filter alone
    let next = format!("after:{}", q.filter.as_deref().unwrap_or_default());
    let state = google.build.state.lock().unwrap();
    match q.page_token {
        Some(token) if token != next => {
            return error(StatusCode::BAD_REQUEST, "Invalid page token");
        }
        None if state.search => return Json(json!({"nextPageToken": next})).into_response(),
        _ => {}
    }
    let builds: Vec<Value> = state
        .builds
        .iter()
        .rev()
        .map(|(b, _, _)| b)
        .filter(|b| b["name"].as_str().is_some_and(|n| n.starts_with(&parent)))
        .filter(|b| {
            tag.as_ref()
                .is_none_or(|t| b["tags"].as_array().is_some_and(|ts| ts.contains(t)))
        })
        .cloned()
        .collect();
    drop(state);
    // an empty repeated field is left out of the answer, as proto3's JSON does
    let body = if builds.is_empty() {
        json!({})
    } else {
        json!({"builds": builds})
    };
    Json(body).into_response()
}
