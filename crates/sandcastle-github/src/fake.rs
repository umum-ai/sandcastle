//! A fake GitHub serving fixture repositories in the shape of the GitHub REST
//! API, for what sandcastle reads: the repository, a commit by branch or SHA
//! (with `commit.tree.sha`), and a commit's tarball.
//!
//! Fixtures are plain directories `<fixtures>/<owner>/<repo>/<branch>/`; at
//! start each repository becomes a git repository whose default branch `main`
//! is committed first and every other branch is one commit on top of it.
//! Commits carry fixed authors and dates, so their SHAs are stable.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::extract::{Path as UrlPath, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::process::Command;

pub const DEFAULT_BRANCH: &str = "main";

/// `owner/repo` → its git directory.
type Repos = Arc<BTreeMap<String, PathBuf>>;

/// Turns every fixture repository into a git repository under `repos_dir`
/// (recreated from scratch), calls `ready`, and serves them.
pub async fn serve(
    fixtures: &Path,
    repos_dir: &Path,
    listener: TcpListener,
    ready: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let repos = Arc::new(build_repos(fixtures, repos_dir).await?);
    ready()?;
    let app = Router::new()
        .route("/repos/{owner}/{repo}", get(repository))
        .route("/repos/{owner}/{repo}/commits/{*git_ref}", get(commit))
        .route("/repos/{owner}/{repo}/tarball/{*git_ref}", get(tarball))
        .with_state(repos);
    axum::serve(listener, app).await?;
    Ok(())
}

async fn build_repos(fixtures: &Path, repos_dir: &Path) -> Result<BTreeMap<String, PathBuf>> {
    if repos_dir.exists() {
        std::fs::remove_dir_all(repos_dir)?;
    }
    let mut repos = BTreeMap::new();
    for owner in subdirs(fixtures)? {
        for repo in subdirs(&owner)? {
            let full = format!("{}/{}", file_name(&owner), file_name(&repo));
            let git_dir = repos_dir.join(&full).join(".git");
            let main = repo.join(DEFAULT_BRANCH);
            if !main.is_dir() {
                bail!("fixture {full} has no `{DEFAULT_BRANCH}` directory");
            }
            std::fs::create_dir_all(&git_dir)?;
            git(&git_dir, None, &["init", "-q", "-b", DEFAULT_BRANCH]).await?;
            commit_tree(&git_dir, &main, DEFAULT_BRANCH).await?;
            for branch in subdirs(&repo)? {
                let name = file_name(&branch);
                if name == DEFAULT_BRANCH {
                    continue;
                }
                git(&git_dir, None, &["read-tree", DEFAULT_BRANCH]).await?;
                git(&git_dir, None, &["branch", &name, DEFAULT_BRANCH]).await?;
                git(
                    &git_dir,
                    None,
                    &["symbolic-ref", "HEAD", &format!("refs/heads/{name}")],
                )
                .await?;
                commit_tree(&git_dir, &branch, &name).await?;
            }
            git(
                &git_dir,
                None,
                &[
                    "symbolic-ref",
                    "HEAD",
                    &format!("refs/heads/{DEFAULT_BRANCH}"),
                ],
            )
            .await?;
            repos.insert(full, git_dir);
        }
    }
    Ok(repos)
}

/// Commits the contents of `tree` on the current branch.
async fn commit_tree(git_dir: &Path, tree: &Path, branch: &str) -> Result<()> {
    git(git_dir, Some(tree), &["add", "-A", "."]).await?;
    git(
        git_dir,
        Some(tree),
        &[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            &format!("fixture {branch}"),
        ],
    )
    .await?;
    Ok(())
}

async fn git(git_dir: &Path, work_tree: Option<&Path>, args: &[&str]) -> Result<Vec<u8>> {
    let mut command = Command::new("git");
    command
        .arg(format!("--git-dir={}", git_dir.display()))
        // Commits do not depend on the user's git configuration.
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "sandcastle fixtures")
        .env("GIT_AUTHOR_EMAIL", "fixtures@sandcastle.invalid")
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_NAME", "sandcastle fixtures")
        .env("GIT_COMMITTER_EMAIL", "fixtures@sandcastle.invalid")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z");
    if let Some(tree) = work_tree {
        command
            .arg(format!("--work-tree={}", tree.display()))
            .current_dir(tree);
    }
    let output = command.args(args).output().await.context("run git")?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(output.stdout)
}

fn subdirs(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("read {}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    Ok(dirs)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        axum::Json(json!({ "message": "Not Found", "status": "404" })),
    )
        .into_response()
}

fn lookup<'a>(repos: &'a Repos, owner: &str, repo: &str) -> Option<&'a PathBuf> {
    repos.get(&format!("{owner}/{repo}"))
}

/// The commit a ref names, or `None`. Refs starting with `-` are never passed to git.
async fn rev_parse(git_dir: &Path, git_ref: &str) -> Option<String> {
    if git_ref.starts_with('-') {
        return None;
    }
    let out = git(
        git_dir,
        None,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{git_ref}^{{commit}}"),
        ],
    )
    .await
    .ok()?;
    Some(String::from_utf8_lossy(&out).trim().to_string())
}

/// The root tree of commit `sha`.
async fn tree(git_dir: &Path, sha: &str) -> Option<String> {
    let out = git(git_dir, None, &["rev-parse", &format!("{sha}^{{tree}}")])
        .await
        .ok()?;
    Some(String::from_utf8_lossy(&out).trim().to_string())
}

async fn repository(
    State(repos): State<Repos>,
    UrlPath((owner, repo)): UrlPath<(String, String)>,
) -> Response {
    if lookup(&repos, &owner, &repo).is_none() {
        return not_found();
    }
    axum::Json(json!({
        "name": repo,
        "full_name": format!("{owner}/{repo}"),
        "default_branch": DEFAULT_BRANCH,
    }))
    .into_response()
}

async fn commit(
    State(repos): State<Repos>,
    UrlPath((owner, repo, git_ref)): UrlPath<(String, String, String)>,
) -> Response {
    let Some(git_dir) = lookup(&repos, &owner, &repo) else {
        return not_found();
    };
    let found = match rev_parse(git_dir, &git_ref).await {
        Some(sha) => tree(git_dir, &sha).await.map(|tree| (sha, tree)),
        None => None,
    };
    match found {
        Some((sha, tree)) => {
            axum::Json(json!({ "sha": sha, "commit": { "tree": { "sha": tree } } })).into_response()
        }
        None => (
            StatusCode::UNPROCESSABLE_ENTITY,
            axum::Json(json!({ "message": format!("No commit found for SHA: {git_ref}") })),
        )
            .into_response(),
    }
}

async fn tarball(
    State(repos): State<Repos>,
    UrlPath((owner, repo, git_ref)): UrlPath<(String, String, String)>,
) -> Response {
    let Some(git_dir) = lookup(&repos, &owner, &repo) else {
        return not_found();
    };
    let Some(sha) = rev_parse(git_dir, &git_ref).await else {
        return not_found();
    };
    let prefix = format!("--prefix={owner}-{repo}-{}/", &sha[..7]);
    match git(
        git_dir,
        None,
        &["archive", "--format=tar.gz", &prefix, &sha],
    )
    .await
    {
        Ok(bytes) => ([(header::CONTENT_TYPE, "application/x-gzip")], bytes).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}
