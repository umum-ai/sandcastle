//! A fake GitHub for the local stack: the part of the GitHub REST API that
//! sandcastle reads, serving repositories from a directory laid out as
//! `<owner>/<repo>/<branch>/<files…>`. The default branch is `main`. A
//! branch's commit SHA is a SHA-1 of its repository, name and files, so it is
//! stable across restarts and differs between branches.
//!
//! - `GET /repos/{owner}/{repo}` → `{full_name, name, default_branch}`
//! - `GET /repos/{owner}/{repo}/branches/{branch}` → `{name, commit: {sha}}`
//! - `GET /repos/{owner}/{repo}/commits/{ref}` → `{sha}`; a ref is a branch, a
//!   full SHA or a unique prefix of 7+ characters; else 422
//! - `GET /repos/{owner}/{repo}/tarball/{ref}` → 302 to
//!   `/codeload/{owner}/{repo}/legacy.tar.gz/{ref}` for any ref of a known
//!   repository, as GitHub redirects to its codeload host; that answers the
//!   gzipped tar of the tree under the top directory `{owner}-{repo}-{sha7}/`,
//!   or 404 for a ref that does not resolve
//!
//! An unknown repository or branch answers 404 `{message}` as GitHub does.

use std::{collections::BTreeMap, fs, path::Path, sync::Arc};

use anyhow::{Context, bail};
use axum::{
    Json, Router,
    extract::{Path as UrlPath, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::json;
use sha1::{Digest, Sha1};

pub const DEFAULT_BRANCH: &str = "main";

#[derive(Debug, Default)]
pub struct Repos(BTreeMap<String, BTreeMap<String, Branch>>);

#[derive(Debug)]
struct Branch {
    sha: String,
    /// Path (with `/`) → contents, sorted by path.
    files: BTreeMap<String, Vec<u8>>,
}

impl Repos {
    /// Reads `<dir>/<owner>/<repo>/<branch>/…`.
    pub fn load(dir: &Path) -> anyhow::Result<Self> {
        let mut repos = BTreeMap::new();
        for owner in subdirs(dir)? {
            for repo in subdirs(&dir.join(&owner))? {
                let full_name = format!("{owner}/{repo}");
                let mut branches = BTreeMap::new();
                for branch in subdirs(&dir.join(&owner).join(&repo))? {
                    let mut files = BTreeMap::new();
                    read_tree(&dir.join(&owner).join(&repo).join(&branch), "", &mut files)?;
                    let sha = commit_sha(&full_name, &branch, &files);
                    branches.insert(branch, Branch { sha, files });
                }
                if !branches.contains_key(DEFAULT_BRANCH) {
                    bail!("{full_name} has no branch {DEFAULT_BRANCH}");
                }
                repos.insert(full_name, branches);
            }
        }
        Ok(Self(repos))
    }

    /// The SHA a ref of `owner/repo` resolves to.
    pub fn resolve(&self, full_name: &str, reference: &str) -> Option<&str> {
        self.find(full_name, reference).map(|b| b.sha.as_str())
    }

    fn find(&self, full_name: &str, reference: &str) -> Option<&Branch> {
        let branches = self.0.get(full_name)?;
        if let Some(branch) = branches.get(reference) {
            return Some(branch);
        }
        if reference.len() < 7 || !reference.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let mut found = branches.values().filter(|b| b.sha.starts_with(reference));
        let branch = found.next()?;
        found.all(|other| other.sha == branch.sha).then_some(branch)
    }
}

fn subdirs(dir: &Path) -> anyhow::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    Ok(names)
}

fn read_tree(
    dir: &Path,
    prefix: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> anyhow::Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        let path = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.file_type()?.is_dir() {
            read_tree(&entry.path(), &format!("{path}/"), files)?;
        } else {
            files.insert(path, fs::read(entry.path())?);
        }
    }
    Ok(())
}

fn commit_sha(full_name: &str, branch: &str, files: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hash = Sha1::new();
    hash.update(format!("{full_name}\0{branch}\0"));
    for (path, contents) in files {
        hash.update(format!("{path}\0{}\0", contents.len()));
        hash.update(contents);
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn router(repos: Repos) -> Router {
    Router::new()
        .route("/repos/{owner}/{repo}", get(repository))
        .route("/repos/{owner}/{repo}/branches/{branch}", get(branch))
        .route("/repos/{owner}/{repo}/commits/{reference}", get(commit))
        .route("/repos/{owner}/{repo}/tarball/{reference}", get(tarball))
        .route(
            "/codeload/{owner}/{repo}/legacy.tar.gz/{reference}",
            get(download),
        )
        .with_state(Arc::new(repos))
}

type Repo = UrlPath<(String, String)>;
type RepoRef = UrlPath<(String, String, String)>;

fn not_found(message: &str) -> Response {
    (StatusCode::NOT_FOUND, Json(json!({"message": message}))).into_response()
}

fn no_commit(reference: &str) -> Response {
    let message = format!("No commit found for SHA: {reference}");
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"message": message})),
    )
        .into_response()
}

async fn repository(State(repos): State<Arc<Repos>>, UrlPath((owner, repo)): Repo) -> Response {
    if !repos.0.contains_key(&format!("{owner}/{repo}")) {
        return not_found("Not Found");
    }
    Json(json!({
        "full_name": format!("{owner}/{repo}"),
        "name": repo,
        "default_branch": DEFAULT_BRANCH,
    }))
    .into_response()
}

async fn branch(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, name)): RepoRef,
) -> Response {
    let Some(branches) = repos.0.get(&format!("{owner}/{repo}")) else {
        return not_found("Not Found");
    };
    match branches.get(&name) {
        Some(b) => Json(json!({"name": name, "commit": {"sha": b.sha}})).into_response(),
        None => not_found("Branch not found"),
    }
}

async fn commit(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, reference)): RepoRef,
) -> Response {
    let full_name = format!("{owner}/{repo}");
    if !repos.0.contains_key(&full_name) {
        return not_found("Not Found");
    }
    match repos.find(&full_name, &reference) {
        Some(b) => Json(json!({"sha": b.sha})).into_response(),
        None => no_commit(&reference),
    }
}

async fn tarball(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, reference)): RepoRef,
) -> Response {
    if !repos.0.contains_key(&format!("{owner}/{repo}")) {
        return not_found("Not Found");
    }
    let location = format!("/codeload/{owner}/{repo}/legacy.tar.gz/{reference}");
    (StatusCode::FOUND, [(header::LOCATION, location)]).into_response()
}

async fn download(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, reference)): RepoRef,
) -> Response {
    let full_name = format!("{owner}/{repo}");
    let Some(b) = repos.find(&full_name, &reference) else {
        return not_found("Not Found");
    };
    match tar_gz(&format!("{owner}-{repo}-{}", &b.sha[..7]), &b.files) {
        Ok(bytes) => ([(header::CONTENT_TYPE, "application/x-gzip")], bytes).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

fn tar_gz(top: &str, files: &BTreeMap<String, Vec<u8>>) -> std::io::Result<Vec<u8>> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    for (path, contents) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, format!("{top}/{path}"), contents.as_slice())?;
    }
    tar.into_inner()?.finish()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use axum::body::Body;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use super::*;

    fn demo() -> Repos {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
        Repos::load(&dir).unwrap()
    }

    async fn get(path: &str) -> (StatusCode, Vec<u8>) {
        let request = axum::http::Request::get(path).body(Body::empty()).unwrap();
        let response = router(demo()).oneshot(request).await.unwrap();
        let status = response.status();
        (
            status,
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
    }

    async fn redirect(path: &str) -> (StatusCode, String) {
        let request = axum::http::Request::get(path).body(Body::empty()).unwrap();
        let response = router(demo()).oneshot(request).await.unwrap();
        let location = response.headers().get(header::LOCATION);
        let location = location.map_or("", |l| l.to_str().unwrap()).to_owned();
        (response.status(), location)
    }

    async fn sha(path: &str) -> String {
        let (status, body) = get(path).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        value["sha"]
            .as_str()
            .or(value["commit"]["sha"].as_str())
            .unwrap()
            .to_owned()
    }

    #[tokio::test]
    async fn serves_the_demo_project() {
        let (status, body) = get("/repos/demo/hello").await;
        assert_eq!(status, StatusCode::OK);
        let repo: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(repo["default_branch"], "main");

        let main = sha("/repos/demo/hello/branches/main").await;
        let feature = sha("/repos/demo/hello/branches/feature").await;
        assert_ne!(main, feature);
        assert_eq!(sha("/repos/demo/hello/commits/main").await, main);
        assert_eq!(
            sha(&format!("/repos/demo/hello/commits/{}", &feature[..7])).await,
            feature
        );
        sha("/repos/demo/infra/commits/main").await;

        let mut web = Vec::new();
        for branch in ["main", "feature", "broken"] {
            web.push(sha(&format!("/repos/demo/web/branches/{branch}")).await);
        }
        web.sort();
        web.dedup();
        assert_eq!(web.len(), 3, "{web:?}");

        assert_eq!(
            get("/repos/demo/hello/commits/nope").await.0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(get("/repos/demo/nope").await.0, StatusCode::NOT_FOUND);

        let (status, location) = redirect("/repos/demo/hello/tarball/nope").await;
        assert_eq!(status, StatusCode::FOUND);
        assert_eq!(get(&location).await.0, StatusCode::NOT_FOUND);
        assert_eq!(
            get("/repos/demo/nope/tarball/main").await.0,
            StatusCode::NOT_FOUND
        );

        let (status, location) = redirect(&format!("/repos/demo/hello/tarball/{main}")).await;
        assert_eq!(status, StatusCode::FOUND);
        let (status, body) = get(&location).await;
        assert_eq!(status, StatusCode::OK);
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(body.as_slice()));
        let paths: Vec<String> = archive
            .entries()
            .unwrap()
            .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
            .collect();
        assert!(
            paths.contains(&format!("demo-hello-{}/Dockerfile", &main[..7])),
            "{paths:?}"
        );
    }
}
