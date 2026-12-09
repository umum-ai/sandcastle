//! Git's database as the fake keeps it: a PR's test merge, commits read and
//! created by the Git database API, and a push of files to any branch.
//!
//! - `GET /repos/{owner}/{repo}/pulls/{number}` has `mergeable`,
//!   `mergeable_state` and `merge_commit_sha`, as GitHub documents them: for
//!   an open PR whose head the fake serves, the test merge of its head onto
//!   its base branch now, computed at once (from the merge base its files
//!   are listed from, path by path: a path both sides changed otherwise is a
//!   conflict), `mergeable: true` and `merge_commit_sha` the test merge
//!   commit (parents its base branch's commit, then its head; on no branch),
//!   or `mergeable: false` and no SHA on a conflict; `null` for any other PR
//! - `POST /_stand/repos/{owner}/{repo}/pulls/{number}/test-merge` (form
//!   `hold=pending|frozen|none`) holds the PR's test merge as GitHub lags
//!   behind: `pending` answers `mergeable: null` (`mergeable_state`
//!   `unknown`, no SHA) as while GitHub computes it; `frozen` keeps the test
//!   merge of now, shown though its base or head move after; `none`
//!   releases it → `{number, hold}`; 404 for no such PR, 422 for another
//!   value (or `frozen` of a PR with no test merge)
//! - `GET /repos/{owner}/{repo}/git/commits/{sha}` → `{sha, url, tree: {sha,
//!   url}, parents: [{sha, url}], message}` of a test merge, a commit created
//!   (below) or a branch's commit, its parents as far as the fake keeps a
//!   history (`Repos::parents`); 404 for any other SHA
//! - `POST /repos/{owner}/{repo}/git/commits` (JSON `{message, tree,
//!   parents}`) with a live installation token (else 401 `Bad credentials`)
//!   → 201 and the commit as read above, its SHA of its tree, parents,
//!   message and the clock's second; 422 for a tree the fake has not shown
//!   (a test merge's, or a commit's read above) or a parent that is no
//!   commit of the repository. It moves no ref: the commit is on no branch,
//!   but any read of a commit by its SHA serves it, as one of a branch
//!   (`/repos/…/commits/{sha}`, the tarball: the files of its tree). The
//!   fake records the token it was created with
//! - `GET /_stand/git-commits` → `{created: [{repo, sha, tree, parents,
//!   message, token}]}`, the commits created, oldest first, `token` the
//!   number `/_stand/tokens` gives the token that created it
//! - `POST /_stand/repos/{owner}/{repo}/branches/{branch}/push` (JSON
//!   `{files: {path: text | null}}`) pushes a commit to the branch: its tree
//!   with each path given written, or removed for `null`, under a SHA of
//!   its own → `{ref, sha}`; JSON `{to: <branch>}` in its place
//!   fast-forwards it to that branch's commit as loaded, when that branch
//!   derives from its head (`.base`), as a push of that commit, and from
//!   then on it shares that branch's history (a PR onto it compares from
//!   their merge base there); nothing is delivered; 404 for no such
//!   branch, 422 for another body or no fast-forward
//!
//! What these change lives in memory only: the kept state (`persist`) keeps
//! none of it, and a push of files is refused 501 by a fake that keeps one.

use std::{collections::BTreeMap, fmt::Write as _, sync::Arc};

use axum::{
    Form, Json,
    extract::{Path as UrlPath, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

use super::{
    Pull, Repos,
    comments::bad_credentials,
    pull_files::served_head,
    pulls::pull_of,
    repos::{Branch, File, commit_sha},
    request::{Params, RepoRef, base, not_found, presented},
    tokens::Tokens,
};

/// A commit of the Git database the fake shows beyond its branches': a
/// test merge, or one created.
#[derive(Debug, Clone)]
struct Commit {
    repo: String,
    tree: String,
    parents: Vec<String>,
    message: String,
    /// The index of the installation token it was created with.
    token: Option<usize>,
}

/// A PR's test merge as GitHub shows it: whether it merges, and its commit.
#[derive(Debug, Clone)]
struct TestMerge {
    mergeable: bool,
    sha: Option<String>,
}

/// How a PR's test merge is held ([`Git::holds`]).
#[derive(Debug, Clone)]
enum Hold {
    Pending,
    Frozen(TestMerge),
}

/// The trees and commits shown, the commits created and the holds.
#[derive(Debug, Default)]
pub(super) struct Git {
    trees: BTreeMap<String, BTreeMap<String, File>>,
    commits: BTreeMap<String, Commit>,
    /// The SHAs of the commits created, oldest first.
    created: Vec<String>,
    holds: BTreeMap<(String, u64), Hold>,
}

fn hex(hash: impl AsRef<[u8]>) -> String {
    hash.as_ref().iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The SHA of a tree of `files`.
fn tree_sha(files: &BTreeMap<String, File>) -> String {
    let mut hash = Sha1::new();
    hash.update("tree\0");
    for (path, file) in files {
        let mode = if file.exec { "755" } else { "644" };
        hash.update(format!("{path}\0{mode}\0{}\0", file.contents.len()));
        hash.update(&file.contents);
    }
    hex(hash.finalize())
}

/// The three-way merge of `ours` and `theirs` from `base`, path by path;
/// `None` on a conflict.
fn merge(base: &Branch, ours: &Branch, theirs: &Branch) -> Option<BTreeMap<String, File>> {
    let same = |a: Option<&File>, b: Option<&File>| match (a, b) {
        (Some(a), Some(b)) => a.contents == b.contents && a.exec == b.exec,
        (a, b) => a.is_none() && b.is_none(),
    };
    let paths = (base.files.keys())
        .chain(ours.files.keys())
        .chain(theirs.files.keys());
    let mut merged = BTreeMap::new();
    for path in paths {
        let (b, o, t) = (
            base.files.get(path),
            ours.files.get(path),
            theirs.files.get(path),
        );
        let kept = if same(o, t) || same(t, b) {
            o
        } else if same(o, b) {
            t
        } else {
            return None;
        };
        if let Some(file) = kept {
            merged.insert(path.clone(), file.clone());
        }
    }
    Some(merged)
}

impl Repos {
    /// The test merge of the open PR `pull` now, its tree and commit shown
    /// from then on; `None` when its head or base is not served.
    fn test_merge(&self, pull: &Pull) -> Option<TestMerge> {
        let base_ref = self.pull_base(pull);
        let tip = self.branch(pull.repo, &base_ref)?;
        let (head_repo, head) = served_head(self, pull)?;
        let from = self.merge_base(pull.repo, &base_ref, head_repo, pull.head);
        let Some(files) = merge(from.as_ref().unwrap_or(&tip), &tip, &head) else {
            return Some(TestMerge {
                mergeable: false,
                sha: None,
            });
        };
        let tree = tree_sha(&files);
        let sha = hex(Sha1::digest(format!(
            "test-merge\0{}\0{}\0{}\0{tree}",
            pull.repo, tip.sha, head.sha
        )));
        let mut git = self.git.lock().unwrap();
        git.trees.insert(tree.clone(), files);
        git.commits.insert(
            sha.clone(),
            Commit {
                repo: pull.repo.to_owned(),
                tree,
                parents: vec![tip.sha, head.sha],
                message: format!("Merge {} into {base_ref}", pull.head),
                token: None,
            },
        );
        drop(git);
        Some(TestMerge {
            mergeable: true,
            sha: Some(sha),
        })
    }

    /// `mergeable`, `mergeable_state` and `merge_commit_sha` of `pull` as
    /// GitHub shows them now: its hold's, else its test merge's (an open
    /// PR's only).
    pub(super) fn mergeability(&self, pull: &Pull, open: bool) -> (Value, &'static str, Value) {
        let key = (pull.repo.to_owned(), pull.number);
        let held = self.git.lock().unwrap().holds.get(&key).cloned();
        let shown = match held {
            Some(Hold::Frozen(merge)) => Some(merge),
            None if open => self.test_merge(pull),
            Some(Hold::Pending) | None => None,
        };
        match shown {
            None => (Value::Null, "unknown", Value::Null),
            Some(m) if m.mergeable => (true.into(), "clean", m.sha.into()),
            Some(_) => (false.into(), "dirty", Value::Null),
        }
    }

    /// The commits created in `repo` whose SHA starts with `prefix`, with the
    /// files of their trees: served like a branch's commit (`Repos::find`).
    pub(super) fn created_commits(&self, repo: &str, prefix: &str) -> Vec<Branch> {
        let git = self.git.lock().unwrap();
        (git.created.iter())
            .filter(|sha| sha.starts_with(prefix))
            .filter_map(|sha| {
                let commit = &git.commits[sha];
                let files = git.trees.get(&commit.tree)?.clone();
                (commit.repo == repo).then(|| Branch {
                    sha: sha.clone(),
                    files,
                })
            })
            .collect()
    }

    /// A commit of `repo` the Git database shows: one of [`Git`]'s, or a
    /// branch's by its full SHA, whose tree is shown from then on.
    fn git_commit(&self, repo: &str, sha: &str) -> Option<Commit> {
        if let Some(commit) = self.git.lock().unwrap().commits.get(sha) {
            return (commit.repo == repo).then(|| commit.clone());
        }
        let branch = self.find(repo, sha).filter(|b| b.sha == sha)?;
        let tree = tree_sha(&branch.files);
        self.git
            .lock()
            .unwrap()
            .trees
            .insert(tree.clone(), branch.files);
        Some(Commit {
            repo: repo.to_owned(),
            tree,
            parents: self.parents(repo, sha),
            message: String::new(),
            token: None,
        })
    }
}

/// A commit as the Git database API shapes it.
fn commit_json(base: &str, sha: &str, commit: &Commit) -> Value {
    let url = |kind: &str, sha: &str| format!("{base}/repos/{}/git/{kind}/{sha}", commit.repo);
    let parents: Vec<Value> = (commit.parents.iter())
        .map(|p| json!({"sha": p, "url": url("commits", p)}))
        .collect();
    json!({
        "sha": sha,
        "url": url("commits", sha),
        "tree": {"sha": commit.tree, "url": url("trees", &commit.tree)},
        "parents": parents,
        "message": commit.message,
    })
}

fn unprocessable(message: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"message": message})),
    )
        .into_response()
}

/// `GET /repos/{owner}/{repo}/git/commits/{sha}`.
pub(super) async fn read_commit(
    State(repos): State<Arc<Repos>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, sha)): RepoRef,
) -> Response {
    let full_name = format!("{owner}/{repo}");
    repos.git_commit(&full_name, &sha).map_or_else(
        || not_found("Not Found"),
        |commit| Json(commit_json(&base(&headers), &sha, &commit)).into_response(),
    )
}

/// `POST /repos/{owner}/{repo}/git/commits`.
pub(super) async fn create_commit(
    State(tokens): State<Arc<Tokens>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo)): UrlPath<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    let token = presented(&headers);
    if !tokens.valid(token) {
        return bad_credentials();
    }
    let full_name = format!("{owner}/{repo}");
    let repos = &tokens.repos;
    if !repos.by_name.contains_key(&full_name) {
        return not_found("Not Found");
    }
    let (Some(message), Some(tree)) = (body["message"].as_str(), body["tree"].as_str()) else {
        return unprocessable("Invalid request: message and tree are required");
    };
    let parents: Option<Vec<String>> = match &body["parents"] {
        Value::Null => Some(Vec::new()),
        Value::Array(list) => list.iter().map(|p| p.as_str().map(str::to_owned)).collect(),
        _ => None,
    };
    let Some(parents) = parents else {
        return unprocessable("Invalid request: parents are SHAs");
    };
    if !repos.git.lock().unwrap().trees.contains_key(tree) {
        return unprocessable("Tree SHA does not exist");
    }
    if parents
        .iter()
        .any(|p| repos.git_commit(&full_name, p).is_none())
    {
        return unprocessable("Parent SHA does not exist or is not a commit object");
    }
    let second = tokens.clock.now().as_secs();
    let sha = hex(Sha1::digest(format!(
        "commit\0{full_name}\0{tree}\0{}\0{message}\0{second}",
        parents.join(" ")
    )));
    let commit = Commit {
        repo: full_name,
        tree: tree.to_owned(),
        parents,
        message: message.to_owned(),
        token: tokens.index_of(token),
    };
    let shown = commit_json(&base(&headers), &sha, &commit);
    let mut git = repos.git.lock().unwrap();
    git.commits.insert(sha.clone(), commit);
    git.created.push(sha);
    drop(git);
    (StatusCode::CREATED, Json(shown)).into_response()
}

/// `GET /_stand/git-commits`.
pub(super) async fn created(State(repos): State<Arc<Repos>>) -> Response {
    let git = repos.git.lock().unwrap();
    let created: Vec<Value> = (git.created.iter())
        .map(|sha| {
            let c = &git.commits[sha];
            json!({
                "repo": c.repo,
                "sha": sha,
                "tree": c.tree,
                "parents": c.parents,
                "message": c.message,
                "token": c.token.map(|i| i + 1),
            })
        })
        .collect();
    drop(git);
    Json(json!({"created": created})).into_response()
}

/// `POST /_stand/repos/{owner}/{repo}/pulls/{number}/test-merge`.
pub(super) async fn hold(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, number)): RepoRef,
    Form(params): Form<Params>,
) -> Response {
    let Some(pull) = pull_of(&repos, &owner, &repo, &number) else {
        return not_found("Not Found");
    };
    let held = match params.get("hold").map(String::as_str) {
        Some("pending") => Some(Hold::Pending),
        Some("frozen") => match repos.test_merge(pull) {
            Some(merge) => Some(Hold::Frozen(merge)),
            None => return unprocessable("the pull request has no test merge"),
        },
        Some("none") => None,
        _ => return unprocessable("hold must be pending, frozen or none"),
    };
    let key = (pull.repo.to_owned(), pull.number);
    let mut git = repos.git.lock().unwrap();
    match held {
        Some(held) => git.holds.insert(key, held),
        None => git.holds.remove(&key),
    };
    drop(git);
    Json(json!({"number": pull.number, "hold": params["hold"]})).into_response()
}

/// `POST /_stand/repos/{owner}/{repo}/branches/{branch}/push`.
pub(super) async fn push_files(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, branch)): RepoRef,
    Json(body): Json<Value>,
) -> Response {
    if repos.state.is_some() {
        let message = "a push of files is not kept: only a fake without a kept state takes one";
        return (
            StatusCode::NOT_IMPLEMENTED,
            Json(json!({"message": message})),
        )
            .into_response();
    }
    let full_name = format!("{owner}/{repo}");
    if let Some(to) = body["to"].as_str() {
        return match repos.fast_forward(&full_name, &branch, to) {
            Ok(sha) => Json(json!({"ref": branch, "sha": sha})).into_response(),
            Err(e) if e.starts_with("Branch") => not_found(e),
            Err(e) => unprocessable(e),
        };
    }
    let Some(head) = repos.branch(&full_name, &branch) else {
        return not_found("Branch not found");
    };
    let Some(edits) = body["files"].as_object() else {
        return unprocessable("files must be an object of paths");
    };
    let mut files = head.files;
    for (path, text) in edits {
        match text {
            Value::String(text) => {
                let contents = text.clone().into_bytes();
                files.insert(
                    path.clone(),
                    File {
                        contents,
                        exec: false,
                    },
                );
            }
            Value::Null => {
                files.remove(path);
            }
            _ => return unprocessable("each file is a text or null"),
        }
    }
    let mut pushes = repos.pushes.lock().unwrap();
    let commits = pushes
        .entry((full_name.clone(), branch.clone()))
        .or_default();
    let label = format!("{branch} files {} after {}", commits.len() + 1, head.sha);
    let sha = commit_sha(&full_name, &label, &files);
    commits.push(Branch {
        sha: sha.clone(),
        files,
    });
    drop(pushes);
    Json(json!({"ref": branch, "sha": sha})).into_response()
}
