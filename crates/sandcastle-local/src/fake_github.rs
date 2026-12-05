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
//! - `GET /user` with `Authorization: Bearer <token>` (or `token <token>`)
//!   → `{login, id, type}` of the demo account [`USERS`] gives that token;
//!   any other token, or none, → 401 `{message: "Bad credentials"}`
//!
//! An unknown repository or branch answers 404 `{message}` as GitHub does.
//!
//! A file's exec bit is kept: in its commit's SHA and in the tarball's mode.
//! A repository with a `slow-build` branch also serves, on request, any
//! branch `slow-build-<x>` (`<x>` of `[a-z0-9-]`, from a letter or digit): the
//! tree of `slow-build` with its `greeting.txt` reading `<repo> from
//! slow-build-<x>`, under a SHA of its own, so that each new `<x>` is a build
//! no index and no layer cache holds yet (demo/README.md).

use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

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

/// The demo accounts and their GitHub tokens: `demo-agent` is the one the
/// stand allows, `demo-outsider` one it does not (`stack-lib.sh` prints both).
pub const USERS: [(&str, &str); 2] = [
    ("demo-agent", "gho_fake_demo_agent_0123456789abcdef"),
    ("demo-outsider", "gho_fake_demo_outsider_0123456789abc"),
];

#[derive(Debug, Default)]
pub struct Repos {
    repos: BTreeMap<String, BTreeMap<String, Branch>>,
    /// The `slow-build-<x>` branches served so far, by repository.
    derived: Mutex<BTreeMap<String, BTreeMap<String, Branch>>>,
}

#[derive(Debug, Clone)]
struct Branch {
    sha: String,
    /// Path (with `/`) → contents and exec bit, sorted by path.
    files: BTreeMap<String, File>,
}

#[derive(Debug, Clone)]
struct File {
    contents: Vec<u8>,
    exec: bool,
}

/// The branch a `slow-build-<x>` ref derives from.
const SLOW_BUILD: &str = "slow-build";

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
        Ok(Self {
            repos,
            derived: Mutex::default(),
        })
    }

    /// The SHA a ref of `owner/repo` resolves to.
    pub fn resolve(&self, full_name: &str, reference: &str) -> Option<String> {
        self.find(full_name, reference).map(|b| b.sha)
    }

    /// The branch `name`: one of the directory, or a `slow-build-<x>`
    /// derived now or earlier.
    fn branch(&self, full_name: &str, name: &str) -> Option<Branch> {
        let branches = self.repos.get(full_name)?;
        if let Some(branch) = branches.get(name) {
            return Some(branch.clone());
        }
        let mut derived = self.derived.lock().unwrap();
        let derived = derived.entry(full_name.into()).or_default();
        if !derived.contains_key(name) {
            derived.insert(name.into(), derive(full_name, branches, name)?);
        }
        derived.get(name).cloned()
    }

    /// A branch, or the commit a full SHA or a unique prefix of 7+ names.
    fn find(&self, full_name: &str, reference: &str) -> Option<Branch> {
        if let Some(branch) = self.branch(full_name, reference) {
            return Some(branch);
        }
        if reference.len() < 7 || !reference.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let derived = self.derived.lock().unwrap();
        let derived = derived
            .get(full_name)
            .into_iter()
            .flat_map(BTreeMap::values);
        let mut found = self.repos[full_name]
            .values()
            .chain(derived)
            .filter(|b| b.sha.starts_with(reference));
        let branch = found.next()?;
        found
            .all(|other| other.sha == branch.sha)
            .then(|| branch.clone())
    }
}

/// The branch `slow-build-<x>` of a repository that has `slow-build`.
fn derive(full_name: &str, branches: &BTreeMap<String, Branch>, reference: &str) -> Option<Branch> {
    let x = reference.strip_prefix(SLOW_BUILD)?.strip_prefix('-')?;
    let valid = x.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && x.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
    if !valid {
        return None;
    }
    let mut files = branches.get(SLOW_BUILD)?.files.clone();
    let repo = full_name.rsplit('/').next().unwrap_or(full_name);
    files.insert(
        "greeting.txt".into(),
        File {
            contents: format!("{repo} from {reference}\n").into_bytes(),
            exec: false,
        },
    );
    let sha = commit_sha(full_name, reference, &files);
    Some(Branch { sha, files })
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

fn read_tree(dir: &Path, prefix: &str, files: &mut BTreeMap<String, File>) -> anyhow::Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        let path = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.file_type()?.is_dir() {
            read_tree(&entry.path(), &format!("{path}/"), files)?;
        } else {
            let exec = {
                use std::os::unix::fs::PermissionsExt;
                entry.metadata()?.permissions().mode() & 0o111 != 0
            };
            let contents = fs::read(entry.path())?;
            files.insert(path, File { contents, exec });
        }
    }
    Ok(())
}

fn commit_sha(full_name: &str, branch: &str, files: &BTreeMap<String, File>) -> String {
    let mut hash = Sha1::new();
    hash.update(format!("{full_name}\0{branch}\0"));
    for (path, file) in files {
        let mode = if file.exec { "755" } else { "644" };
        hash.update(format!("{path}\0{mode}\0{}\0", file.contents.len()));
        hash.update(&file.contents);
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
        .route("/user", get(user))
        .with_state(Arc::new(repos))
}

async fn user(headers: header::HeaderMap) -> Response {
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or(v.strip_prefix("token ")));
    match (1..)
        .zip(USERS)
        .find(|(_, (_, token))| Some(*token) == presented)
    {
        Some((id, (login, _))) => {
            Json(json!({"login": login, "id": id, "type": "User"})).into_response()
        }
        None => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"message": "Bad credentials"})),
        )
            .into_response(),
    }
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
    if !repos.repos.contains_key(&format!("{owner}/{repo}")) {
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
    let full_name = format!("{owner}/{repo}");
    if !repos.repos.contains_key(&full_name) {
        return not_found("Not Found");
    }
    match repos.branch(&full_name, &name) {
        Some(b) => Json(json!({"name": name, "commit": {"sha": b.sha}})).into_response(),
        None => not_found("Branch not found"),
    }
}

async fn commit(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, reference)): RepoRef,
) -> Response {
    let full_name = format!("{owner}/{repo}");
    if !repos.repos.contains_key(&full_name) {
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
    if !repos.repos.contains_key(&format!("{owner}/{repo}")) {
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

fn tar_gz(top: &str, files: &BTreeMap<String, File>) -> std::io::Result<Vec<u8>> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    for (path, file) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(file.contents.len() as u64);
        header.set_mode(if file.exec { 0o755 } else { 0o644 });
        let contents = file.contents.as_slice();
        tar.append_data(&mut header, format!("{top}/{path}"), contents)?;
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
        get_from(router(demo()), path).await
    }

    async fn get_from(router: Router, path: &str) -> (StatusCode, Vec<u8>) {
        let request = axum::http::Request::get(path).body(Body::empty()).unwrap();
        let response = router.oneshot(request).await.unwrap();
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

    #[tokio::test]
    async fn user_names_the_demo_account_of_a_token_and_refuses_any_other() {
        let user = |auth: Option<String>| async move {
            let mut request = axum::http::Request::get("/user");
            if let Some(auth) = auth {
                request = request.header(header::AUTHORIZATION, auth);
            }
            let response = router(demo())
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            let status = response.status();
            let body = response.into_body().collect().await.unwrap().to_bytes();
            (
                status,
                serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            )
        };
        for (login, token) in USERS {
            for scheme in ["Bearer", "token"] {
                let (status, body) = user(Some(format!("{scheme} {token}"))).await;
                assert_eq!(
                    (status, body["login"].as_str()),
                    (StatusCode::OK, Some(login))
                );
            }
        }
        for auth in [
            Some("Bearer gho_unknown".into()),
            Some(USERS[0].1.into()),
            None,
        ] {
            let (status, body) = user(auth.clone()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{auth:?}");
            assert_eq!(body["message"], "Bad credentials");
        }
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
        let mut site = Vec::new();
        for branch in ["main", "second", "broken-build"] {
            site.push(sha(&format!("/repos/demo/site/branches/{branch}")).await);
        }
        site.sort();
        site.dedup();
        assert_eq!(site.len(), 3, "{site:?}");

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

    /// The files of a tarball the fake answers: path → (mode, contents).
    async fn tarball(
        router: Router,
        owner_repo: &str,
        reference: &str,
    ) -> BTreeMap<String, (u32, String)> {
        let (status, body) = get_from(
            router,
            &format!("/codeload/{owner_repo}/legacy.tar.gz/{reference}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{reference}");
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(body.as_slice()));
        let mut files = BTreeMap::new();
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let path = entry.path().unwrap().to_string_lossy().into_owned();
            let path = path.split_once('/').unwrap().1.to_owned();
            let mode = entry.header().mode().unwrap();
            let mut text = String::new();
            std::io::Read::read_to_string(&mut entry, &mut text).unwrap();
            files.insert(path, (mode, text));
        }
        files
    }

    #[tokio::test]
    async fn a_files_exec_bit_is_kept_in_its_commits_sha_and_its_tarball() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("o/r/main");
        std::fs::create_dir_all(&main).unwrap();
        std::fs::write(main.join("run.sh"), "echo hi\n").unwrap();
        std::fs::write(main.join("data.txt"), "x\n").unwrap();
        let mode = |m| {
            std::fs::set_permissions(main.join("run.sh"), fs::Permissions::from_mode(m)).unwrap()
        };
        mode(0o644);
        let plain = Repos::load(dir.path())
            .unwrap()
            .resolve("o/r", "main")
            .unwrap();
        mode(0o755);
        let repos = Repos::load(dir.path()).unwrap();
        let exec = repos.resolve("o/r", "main").unwrap();
        // only the exec bit changed: another commit
        assert_ne!(plain, exec);
        let files = tarball(router(repos), "o/r", &exec).await;
        assert_eq!(files["run.sh"].0, 0o755);
        assert_eq!(files["data.txt"].0, 0o644);
        // the demo's migration script is executable
        let main = demo().resolve("demo/hello", "main").unwrap();
        let files = tarball(router(demo()), "demo/hello", &main).await;
        assert_eq!(files["migrate.sh"].0, 0o755);
        assert_eq!(files["Dockerfile"].0, 0o644);
    }

    #[tokio::test]
    async fn a_slow_build_ref_of_any_suffix_is_served_on_request_with_its_own_greeting_and_sha() {
        // One running fake, never reloaded.
        let app = router(demo());
        let slow = demo().resolve("demo/hello", "slow-build").unwrap();
        let mut shas = vec![slow.clone()];
        for x in ["a1", "2026-12-05-b"] {
            let reference = format!("slow-build-{x}");
            let (status, body) = get_from(
                app.clone(),
                &format!("/repos/demo/hello/commits/{reference}"),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{reference}");
            let sha = serde_json::from_slice::<serde_json::Value>(&body).unwrap()["sha"]
                .as_str()
                .unwrap()
                .to_owned();
            let (status, body) = get_from(
                app.clone(),
                &format!("/repos/demo/hello/branches/{reference}"),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let branch: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(branch["commit"]["sha"], sha.as_str());
            // fetched by its SHA: slow-build's tree with a greeting of its own
            let files = tarball(app.clone(), "demo/hello", &sha).await;
            let base = tarball(app.clone(), "demo/hello", &slow).await;
            assert_eq!(files["greeting.txt"].1, format!("hello from {reference}\n"));
            assert_eq!(files["Dockerfile"], base["Dockerfile"]);
            assert_eq!(files["migrate.sh"], base["migrate.sh"]);
            assert_eq!(files.len(), base.len());
            // by a prefix too, and the same again on the next request
            let (status, _) = get_from(
                app.clone(),
                &format!("/repos/demo/hello/commits/{}", &sha[..7]),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let (_, again) = get_from(
                app.clone(),
                &format!("/repos/demo/hello/commits/{reference}"),
            )
            .await;
            assert!(String::from_utf8(again).unwrap().contains(&sha));
            shas.push(sha);
        }
        shas.dedup();
        assert_eq!(shas.len(), 3, "{shas:?}");
        // slow-build's Dockerfile copies the greeting before its slow step,
        // so a new greeting misses the layer cache of that step
        let dockerfile = &tarball(app.clone(), "demo/hello", &slow).await["Dockerfile"].1;
        let copy = dockerfile.find("COPY greeting.txt").unwrap();
        let sleep = dockerfile.find("sleep 30").unwrap();
        assert!(copy < sleep, "{dockerfile}");
        // no other suffix and no other repository derives a ref
        for (repo, reference) in [
            ("demo/hello", "slow-build-"),
            ("demo/hello", "slow-build-A"),
            ("demo/hello", "slow-build--x"),
            ("demo/hello", "slow-probe-x"),
            ("demo/web", "slow-build-x"),
        ] {
            let (status, _) =
                get_from(app.clone(), &format!("/repos/{repo}/commits/{reference}")).await;
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{repo} {reference}"
            );
        }
    }
}
