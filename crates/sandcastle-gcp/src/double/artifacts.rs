//! Artifact Registry's Docker packages (API v1): `tags.list` (in pages, by
//! `pageSize` and `nextPageToken`), `tags.delete`, `versions.delete` and
//! `operations.get`, and the test side's pushes and reads.
//!
//! As documented: deleting a tag leaves its version; deleting a version that
//! a tag still points to is refused (400 `FAILED_PRECONDITION`) unless the
//! request says `force=true`, which deletes its tags with it. A version
//! delete answers a long-running `Operation`, not done, and done at its
//! first get. An image is named here as Docker names it,
//! `<location>-docker.pkg.dev/<project>/<repository>/<package>`, with
//! `:<tag>` or `@<digest>`. Besides, for the contract suite's cleanup:
//! `repositories.list` (one page) and `repositories.delete` (the repository
//! with its images; an `Operation` done at once, 404 for an unknown one).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Google, Shared, error};

/// The double's images.
#[derive(Default)]
pub struct Artifacts {
    state: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// Each tag, `<image>:<tag>`: the digest it points to.
    tags: BTreeMap<String, String>,
    /// Each version, `<image>@<digest>`.
    versions: BTreeSet<String>,
    /// Whether a version delete ever carried `force=true`.
    forced: bool,
    /// The operations made, each done once read.
    operations: u64,
    /// The largest page a list answers.
    page: Option<usize>,
    /// The repositories made, by resource name, beside those of the images.
    repositories: BTreeSet<String>,
}

/// The image prefix of the repository `projects/{p}/locations/{l}/repositories/{r}`.
fn repository_image(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.split('/').collect();
    let ["projects", p, "locations", l, "repositories", r] = parts[..] else {
        return None;
    };
    Some(format!("{l}-docker.pkg.dev/{p}/{r}/"))
}

impl Artifacts {
    /// Pushes `digest` as `image` (`<image>:<tag>`): the version, and the tag
    /// moved to it.
    ///
    /// # Panics
    ///
    /// When `image` has no tag, or the lock on the double's state is
    /// poisoned.
    pub fn push(&self, image: &str, digest: &str) {
        let (repository, _) = image
            .rsplit_once(':')
            .filter(|(_, tag)| !tag.contains('/'))
            .unwrap_or_else(|| panic!("{image} has no tag"));
        let mut state = self.state.lock().unwrap();
        state.versions.insert(format!("{repository}@{digest}"));
        state.tags.insert(image.into(), digest.into());
    }

    /// Makes the empty repository `name`
    /// (`projects/{p}/locations/{l}/repositories/{r}`).
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn repository(&self, name: &str) {
        self.state.lock().unwrap().repositories.insert(name.into());
    }

    /// The repositories, by resource name: those made and those of the
    /// images pushed.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn repositories(&self) -> BTreeSet<String> {
        let state = self.state.lock().unwrap();
        let mut all = state.repositories.clone();
        for image in state.versions.iter().chain(state.tags.keys()) {
            let parts: Vec<&str> = image.splitn(4, '/').collect();
            if let [host, project, repository, _] = parts[..]
                && let Some(location) = host.strip_suffix("-docker.pkg.dev")
            {
                all.insert(format!(
                    "projects/{project}/locations/{location}/repositories/{repository}"
                ));
            }
        }
        drop(state);
        all
    }

    /// Every tag, `<image>:<tag>`: the digest it points to.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn tags(&self) -> BTreeMap<String, String> {
        self.state.lock().unwrap().tags.clone()
    }

    /// Every version, `<image>@<digest>`, sorted.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn versions(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();
        state.versions.iter().cloned().collect()
    }

    /// Whether a version delete ever carried `force=true`.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn forced(&self) -> bool {
        self.state.lock().unwrap().forced
    }

    /// Lists at most `n` tags per answer.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn page(&self, n: usize) {
        self.state.lock().unwrap().page = Some(n);
    }
}

pub(super) fn routes() -> Router<Arc<Google>> {
    const PACKAGE: &str =
        "/v1/projects/{project}/locations/{location}/repositories/{repository}/packages/{package}";
    const REPOSITORIES: &str = "/v1/projects/{project}/locations/{location}/repositories";
    Router::new()
        .route(REPOSITORIES, get(repositories))
        .route(
            &format!("{REPOSITORIES}/{{repository}}"),
            delete(drop_repository),
        )
        .route(&format!("{PACKAGE}/tags"), get(list))
        .route(&format!("{PACKAGE}/tags/{{tag}}"), delete(untag))
        .route(&format!("{PACKAGE}/versions/{{version}}"), delete(remove))
        .route(
            "/v1/projects/{project}/locations/{location}/operations/{operation}",
            get(operation),
        )
}

/// A package's path segments.
#[derive(Deserialize)]
struct PackagePath {
    project: String,
    location: String,
    repository: String,
    package: String,
}

impl PackagePath {
    /// Its resource name.
    fn name(&self) -> String {
        format!(
            "projects/{}/locations/{}/repositories/{}/packages/{}",
            self.project, self.location, self.repository, self.package
        )
    }

    /// Its image as Docker names it.
    fn image(&self) -> String {
        format!(
            "{}-docker.pkg.dev/{}/{}/{}",
            self.location, self.project, self.repository, self.package
        )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Paging {
    page_size: Option<usize>,
    page_token: Option<String>,
}

/// The package's tags, sorted by name, in pages.
async fn list(
    State(google): Shared,
    Path(package): Path<PackagePath>,
    Query(q): Query<Paging>,
    headers: HeaderMap,
) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let Ok(start) = q.page_token.as_deref().map_or(Ok(0), str::parse::<usize>) else {
        return error(StatusCode::BAD_REQUEST, "Invalid page token");
    };
    let (image, name) = (format!("{}:", package.image()), package.name());
    let state = google.artifacts.state.lock().unwrap();
    let size = q.page_size.unwrap_or(1000).min(state.page.unwrap_or(1000));
    let all: Vec<Value> = (state.tags.iter())
        .filter_map(|(t, digest)| Some((t.strip_prefix(&image)?, digest)))
        .map(|(tag, digest)| {
            json!({"name": format!("{name}/tags/{tag}"), "version": format!("{name}/versions/{digest}")})
        })
        .collect();
    drop(state);
    let tags: Vec<&Value> = all.iter().skip(start).take(size).collect();
    let mut body = json!({});
    if !tags.is_empty() {
        body["tags"] = json!(tags);
    }
    if start + size < all.len() {
        body["nextPageToken"] = json!((start + size).to_string());
    }
    Json(body).into_response()
}

#[derive(Deserialize)]
struct Tagged {
    #[serde(flatten)]
    package: PackagePath,
    tag: String,
}

async fn untag(State(google): Shared, Path(p): Path<Tagged>, headers: HeaderMap) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let tag = format!("{}:{}", p.package.image(), p.tag);
    let gone = google.artifacts.state.lock().unwrap().tags.remove(&tag);
    if gone.is_none() {
        return not_found();
    }
    Json(json!({})).into_response()
}

#[derive(Deserialize)]
struct Version {
    #[serde(flatten)]
    package: PackagePath,
    version: String,
}

#[derive(Deserialize)]
struct Force {
    force: Option<bool>,
}

async fn remove(
    State(google): Shared,
    Path(p): Path<Version>,
    Query(q): Query<Force>,
    headers: HeaderMap,
) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let force = q.force.unwrap_or(false);
    let image = p.package.image();
    let mut state = google.artifacts.state.lock().unwrap();
    state.forced |= force;
    if !state.versions.contains(&format!("{image}@{}", p.version)) {
        return not_found();
    }
    let ours = |t: &String, d: &String| *d == p.version && t.starts_with(&format!("{image}:"));
    if !force && state.tags.iter().any(|(t, d)| ours(t, d)) {
        let message = format!(
            "Version {} has tags; delete them first or use force",
            p.version
        );
        let body =
            json!({"error": {"code": 400, "message": message, "status": "FAILED_PRECONDITION"}});
        return (StatusCode::BAD_REQUEST, Json(body)).into_response();
    }
    state.tags.retain(|t, d| !ours(t, d));
    state.versions.remove(&format!("{image}@{}", p.version));
    state.operations += 1;
    let name = format!(
        "projects/{}/locations/{}/operations/{}",
        p.package.project, p.package.location, state.operations
    );
    drop(state);
    Json(json!({"name": name, "done": false})).into_response()
}

#[derive(Deserialize)]
struct OperationPath {
    project: String,
    location: String,
    operation: String,
}

async fn operation(
    State(google): Shared,
    Path(p): Path<OperationPath>,
    headers: HeaderMap,
) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let made = google.artifacts.state.lock().unwrap().operations;
    if !p
        .operation
        .parse::<u64>()
        .is_ok_and(|n| (1..=made).contains(&n))
    {
        return not_found();
    }
    let name = format!(
        "projects/{}/locations/{}/operations/{}",
        p.project, p.location, p.operation
    );
    let response = json!({"@type": "type.googleapis.com/google.protobuf.Empty"});
    Json(json!({"name": name, "done": true, "response": response})).into_response()
}

fn not_found() -> Response {
    let body = json!({"error": {"code": 404, "message": "Requested entity was not found.", "status": "NOT_FOUND"}});
    (StatusCode::NOT_FOUND, Json(body)).into_response()
}

/// `repositories.list`: every repository of the location, in one page.
async fn repositories(
    State(google): Shared,
    Path((project, location)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let parent = format!("projects/{project}/locations/{location}/repositories/");
    let names = google.artifacts.repositories();
    let listed: Vec<Value> = (names.iter())
        .filter(|n| n.starts_with(&parent))
        .map(|n| json!({ "name": n, "format": "DOCKER" }))
        .collect();
    Json(json!({ "repositories": listed })).into_response()
}

/// `repositories.delete`: the repository with its tags and versions, an
/// `Operation` done at once.
async fn drop_repository(
    State(google): Shared,
    Path((project, location, repository)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    if !google.authorized(&headers) {
        return error(StatusCode::UNAUTHORIZED, "Invalid Credentials");
    }
    let name = format!("projects/{project}/locations/{location}/repositories/{repository}");
    if !google.artifacts.repositories().contains(&name) {
        return error(StatusCode::NOT_FOUND, "Requested entity was not found.");
    }
    let image = repository_image(&name).unwrap_or_default();
    let mut state = google.artifacts.state.lock().unwrap();
    state.repositories.remove(&name);
    state.tags.retain(|t, _| !t.starts_with(&image));
    state.versions.retain(|v| !v.starts_with(&image));
    state.operations += 1;
    let operation = format!(
        "projects/{project}/locations/{location}/operations/repository-{}",
        state.operations
    );
    drop(state);
    Json(json!({ "name": operation, "done": true })).into_response()
}
