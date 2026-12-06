//! A fake GitHub for the local stack.
//!
//! It serves the part of the GitHub REST API that
//! sandcastle reads, serving repositories from a directory laid out as
//! `<owner>/<repo>/<branch>/<files…>`. The default branch is `main`, or
//! the branch a file of default branches names for the repository
//! ([`Repos::with_default_branches`], read at every request). A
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
//! - `GET /{owner}/{repo}/tree/{ref}/{path}` (GitHub's web page of a
//!   directory at a commit, a component's `diff_url`) → an HTML page listing
//!   every file under `path` at that ref with its contents; 404 when there
//!   is none
//! - `GET /repos/{owner}/{repo}/contents/{path}?ref={ref}` → the bytes of
//!   the file `path` at that ref, raw, when `Accept` asks for GitHub's
//!   `application/vnd.github.raw+json` (or `…raw`); a directory there is,
//!   as on GitHub, its listing `[{name, path, type}]` as `application/json`;
//!   404 when nothing is there or the ref does not resolve. Without the raw
//!   media type, 406: this fake serves no other representation
//! - `GET /{owner}/{repo}/blob/{ref}/{path}` (GitHub's web page of a file at
//!   a commit, the pending config's link) → an HTML page of that file's
//!   contents; 404 when there is none
//!
//! - `GET /repos/{owner}/{repo}/pulls/{number}` → the pull request as
//!   GitHub shapes it (`{url, html_url, number, state, title, merged, head:
//!   {label, ref, sha, repo}, base: {label, ref, sha, repo}}`, each `repo`
//!   `{id, name, full_name, owner: {login}}`) for the PRs of [`PULLS`]; 404
//!   for any other number, an issue's too. A same-repository PR's head is
//!   its head branch as it is now (pushes included)
//! - `POST /_stand/repos/{owner}/{repo}/pulls/{number}/push` pushes a new
//!   commit to a same-repository PR's head branch: its tree with the
//!   greeting `<repo> from pull request <number>, push <k>` (k counting the
//!   pushes to that branch since the fake started), under a SHA of its own;
//!   → `{number, ref, sha, greeting}`; 404 for no such PR, 422 for a fork's.
//!   The branch then resolves to the new commit; every earlier head stays
//!   served by its SHA. Pushes live in memory: a restart forgets them
//!
//! - `GET /tampered-releases/{tag}/{file}`: a release source of `IaC`
//!   binaries laid out as `OpenTofu`'s (tag `v<version>`, files `tofu_…`; an
//!   instance's `iac_releases`) and as Terraform's (tag `<version>`, files
//!   `terraform_…`; its `terraform_releases`) whose archives do not match
//!   the checksums it publishes ([`tampered`]);
//!   `GET /silent-releases/{…}` never answers
//!
//! - `GET /user` with `Authorization: Bearer <token>` (or `token <token>`)
//!   → `{login, id, type}` of the demo account [`USERS`] gives that token;
//!   any other token, or none, → 401 `{message: "Bad credentials"}`
//!
//! - with a GitHub App ([`router_with_app`]), its user authorization as
//!   GitHub documents it: `GET /login/oauth/authorize` (`client_id`,
//!   `redirect_uri`, `state`, `code_challenge`, `code_challenge_method=S256`)
//!   shows a page where the person picks a demo account or cancels; its
//!   `POST` sends the browser to `redirect_uri` with a code ([`CODE_PREFIX`])
//!   and the state, or with `error=access_denied`; `POST
//!   /login/oauth/access_token` (form: `client_id`, `client_secret`, `code`,
//!   `redirect_uri`, `code_verifier`) redeems a code once for a user token
//!   ([`TOKEN_PREFIX`]) that `/user` answers for, and answers a refusal with
//!   200 and an `error` field, as GitHub does; JSON with `Accept:
//!   application/json`, else form-encoded
//! - `GET /demo/callback`: the stand's demo redirect page, showing the code
//!   and state, or the error and its description, it was sent
//! - `GET /clients/{name}`: Client ID Metadata Documents of the stand's
//!   demo clients, each naming URLs at the host the request was sent to
//!   (`Host`): [`DEMO_DOCUMENT`], a public client whose redirect URI is the
//!   demo page, and [`WRONG_DOCUMENTS`], each unusable in one way
//!
//! - the issues [`ISSUES`] and the pull requests [`PULLS`] of [`ISSUE_REPO`]
//!   (a PR is an issue to the comments API, as on GitHub) and their
//!   comments, in memory:
//!   `POST /repos/{owner}/{repo}/issues/{number}/comments` (`{"body"}`) →
//!   201 and the comment `{id, node_id, url, html_url, issue_url, body,
//!   user: {login, id, type}, created_at, updated_at}`, authored by the
//!   demo account whose token it presents, or by [`BOT_LOGIN`] (`type: Bot`)
//!   for the installation's token; another token → 401 `Bad credentials`;
//!   `GET` of the same path lists them, oldest first; `PATCH
//!   /repos/{owner}/{repo}/issues/comments/{comment_id}` (`{"body"}`) edits
//!   one, its author only; `GET /{owner}/{repo}/issues/{number}` is the
//!   issue's page, its comments and a form that posts one as a chosen demo
//!   account or a demo bot ([`BOTS`], `type: Bot`), and `GET
//!   /{owner}/{repo}/pull/{number}` the same for a PR, showing its head
//!   branch and state; the list takes GitHub's
//!   `per_page` (default 30, at most 100) and `page` (from 1)
//! - `GET /repos/{owner}/{repo}/collaborators/{username}/permission` →
//!   `{permission, role_name, user}` of [`ISSUE_REPO`]'s collaborators
//!   ([`ISSUE_REPO_PERMISSIONS`]; `none` for the bots), 404 for any other
//!   login or repository, 401 without a token the fake knows (the
//!   installation's, a demo account's or a demo bot's)
//! - `GET /_stand/comment-writes` → `{refused}`; `POST` of the form
//!   `refused=true|false` (and optionally `back`, a local path to 303 to)
//!   switches it: while refused, Sandcastle's bot (the installation's token)
//!   creating or editing a comment is answered 503, nothing stored or
//!   delivered; the issue pages show it and a button flips it
//! - `GET /_stand/deliveries/{comment_id}` → the exact bytes of the
//!   comment's last delivery (404 when none was sent), for a walk that
//!   sends the same delivery again
//! - with an [`Installation`], each comment created or edited is delivered
//!   in the background to its webhook URL as GitHub delivers an
//!   `issue_comment` event (`created`, `edited` with `changes.body.from`):
//!   `X-GitHub-Event`, `X-GitHub-Delivery`, and `X-Hub-Signature-256` over
//!   the exact bytes sent ([`sandcastle_core::webhook`]); the payload has
//!   `action`, `issue`, `comment`, `repository`, `sender` and
//!   `installation`; a failed delivery is logged, not retried; the `issue`
//!   of a PR's comment has `pull_request` (`url`, `html_url`, `diff_url`,
//!   `patch_url`, `merged_at`), its `title` and `state` are the PR's, and an
//!   issue's has no `pull_request`
//!
//! An unknown repository or branch answers 404 `{message}` as GitHub does.
//!
//! A branch directory holding a file `.base` derives from the branch that
//! file names (its first line): its tree is that branch's tree with the
//! directory's own files (all but `.base`) added or replacing theirs, and
//! its SHA is the same SHA-1 of the resulting tree, so a ref of the demo
//! holds only the files it changes.
//!
//! A file's exec bit is kept: in its commit's SHA and in the tarball's mode.
//! A repository with a `slow-build` branch also serves, on request, any
//! branch `slow-build-<x>` (`<x>` of `[a-z0-9-]`, from a letter or digit): the
//! tree of `slow-build` with its `greeting.txt` reading `<repo> from
//! slow-build-<x>`, under a SHA of its own, so that each new `<x>` is a build
//! no index and no layer cache holds yet (demo/README.md).

use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{Context, bail};
use axum::{
    Json, Router,
    extract::{Form, Path as UrlPath, Query, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use serde_json::json;
use sha1::{Digest, Sha1};

pub const DEFAULT_BRANCH: &str = "main";

/// The demo accounts and their GitHub tokens.
///
/// The demo accounts and their GitHub tokens: `demo-agent` is the agent the
/// stand allows, `demo-outsider` an account it does not, `demo-approver`
/// the human it allows and names an approver, `demo-reader` an account it
/// allows that has no write access to [`ISSUE_REPO`] (`stack-lib.sh` prints
/// each).
pub const USERS: [(&str, &str); 4] = [
    ("demo-agent", "gho_fake_demo_agent_0123456789abcdef"),
    ("demo-outsider", "gho_fake_demo_outsider_0123456789abc"),
    ("demo-approver", "gho_fake_demo_approver_0123456789abc"),
    ("demo-reader", "gho_fake_demo_reader_0123456789abcde"),
];

/// Each demo account's permission on [`ISSUE_REPO`].
///
/// Each demo account's permission on [`ISSUE_REPO`], as GitHub's
/// collaborator permission names it (`admin`, `write`, `read` or `none`):
/// demo-reader reads only; demo-outsider may write, so only `allow` keeps it
/// out. Sandcastle's bot is no collaborator.
pub const ISSUE_REPO_PERMISSIONS: [(&str, &str); 4] = [
    ("demo-agent", "write"),
    ("demo-outsider", "write"),
    ("demo-approver", "admin"),
    ("demo-reader", "read"),
];

#[derive(Debug, Default)]
pub struct Repos {
    by_name: BTreeMap<String, BTreeMap<String, Branch>>,
    /// The `slow-build-<x>` branches served so far, by repository.
    derived: Mutex<BTreeMap<String, BTreeMap<String, Branch>>>,
    /// The file of default branches, if any.
    default_branches: Option<PathBuf>,
    /// The commits pushed to a branch (`/_stand/…/push`), oldest first, by
    /// repository and branch: the last is the branch's head.
    pushes: Mutex<BTreeMap<(String, String), Vec<Branch>>>,
}

/// A pull request the fake serves (`GET …/pulls/{number}`).
pub struct Pull {
    pub repo: &'static str,
    pub number: u64,
    pub title: &'static str,
    /// Its head branch.
    pub head: &'static str,
    /// `open` or `closed`.
    pub state: &'static str,
    /// Whether it was merged (then `closed`).
    pub merged: bool,
    /// The repository its head lives in, when that is a fork: its head
    /// branch is no branch the fake serves, and its SHA no commit.
    pub fork: Option<&'static str>,
}

/// The stand's pull requests of [`ISSUE_REPO`].
///
/// The stand's pull requests of [`ISSUE_REPO`], numbered apart from its
/// issues ([`ISSUES`]): 3 open, its head greeting differently from `main`;
/// 4 closed, with a head of its own; 5 from a fork; 6 merged, with a head of
/// its own.
pub const PULLS: [Pull; 4] = [
    Pull {
        repo: ISSUE_REPO,
        number: 3,
        title: "A new greeting",
        head: "pr-greeting",
        state: "open",
        merged: false,
        fork: None,
    },
    Pull {
        repo: ISSUE_REPO,
        number: 4,
        title: "A greeting that was never merged",
        head: "pr-closed",
        state: "closed",
        merged: false,
        fork: None,
    },
    Pull {
        repo: ISSUE_REPO,
        number: 5,
        title: "A greeting from a fork",
        head: "patch-1",
        state: "open",
        merged: false,
        fork: Some("demo-fork/hello"),
    },
    Pull {
        repo: ISSUE_REPO,
        number: 6,
        title: "A greeting that was merged",
        head: "pr-merged",
        state: "closed",
        merged: true,
        fork: None,
    },
];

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
    ///
    /// # Errors
    ///
    /// When a directory of the layout cannot be read, a branch's base is unknown or
    /// loops, or a repository has no `main` branch.
    pub fn load(dir: &Path) -> anyhow::Result<Self> {
        let mut repos = BTreeMap::new();
        for owner in subdirs(dir)? {
            for repo in subdirs(&dir.join(&owner))? {
                let full_name = format!("{owner}/{repo}");
                let mut trees = BTreeMap::new();
                for branch in subdirs(&dir.join(&owner).join(&repo))? {
                    let mut files = BTreeMap::new();
                    read_tree(&dir.join(&owner).join(&repo).join(&branch), "", &mut files)?;
                    let base = files.remove(BASE).map(|f| {
                        let text = String::from_utf8_lossy(&f.contents).into_owned();
                        text.lines().next().unwrap_or_default().trim().to_owned()
                    });
                    trees.insert(branch, (base, files));
                }
                let mut branches = BTreeMap::new();
                for branch in trees.keys() {
                    let files = based(&full_name, &trees, branch, 0)?;
                    let sha = commit_sha(&full_name, branch, &files);
                    branches.insert(branch.clone(), Branch { sha, files });
                }
                if !branches.contains_key(DEFAULT_BRANCH) {
                    bail!("{full_name} has no branch {DEFAULT_BRANCH}");
                }
                repos.insert(full_name, branches);
            }
        }
        Ok(Self {
            by_name: repos,
            derived: Mutex::default(),
            default_branches: None,
            pushes: Mutex::default(),
        })
    }

    /// The repositories of `self` and of `other` together (a stand serves
    /// `demo/repos` and its generated control repository); a repository in
    /// both is refused.
    ///
    /// # Errors
    ///
    /// When a repository is in both.
    pub fn with(mut self, other: Self) -> anyhow::Result<Self> {
        for (name, branches) in other.by_name {
            if self.by_name.insert(name.clone(), branches).is_some() {
                bail!("{name} is in more than one directory of repositories");
            }
        }
        Ok(self)
    }

    /// The same, the default branch of a repository read at every request
    /// from `file`: lines `<owner>/<repo> <branch>`, the last line of a
    /// repository naming one of its branches winning; `main` for a
    /// repository it does not name, or when the file is missing.
    #[must_use]
    pub fn with_default_branches(self, file: PathBuf) -> Self {
        Self {
            default_branches: Some(file),
            ..self
        }
    }

    /// The default branch of a known repository.
    fn default_branch(&self, full_name: &str) -> String {
        let text = self
            .default_branches
            .as_ref()
            .and_then(|file| fs::read_to_string(file).ok())
            .unwrap_or_default();
        text.lines()
            .filter_map(|line| line.split_once(' '))
            .filter(|(repo, branch)| {
                *repo == full_name && self.by_name[full_name].contains_key(*branch)
            })
            .map(|(_, branch)| branch.to_owned())
            .last()
            .unwrap_or_else(|| DEFAULT_BRANCH.into())
    }

    /// The tree a ref of `owner/repo` resolves to, as its tarball serves
    /// it: each file's path and contents.
    pub fn tree(&self, full_name: &str, reference: &str) -> Option<BTreeMap<String, Vec<u8>>> {
        let branch = self.find(full_name, reference)?;
        Some(
            branch
                .files
                .into_iter()
                .map(|(p, f)| (p, f.contents))
                .collect(),
        )
    }

    /// The SHA a ref of `owner/repo` resolves to.
    pub fn resolve(&self, full_name: &str, reference: &str) -> Option<String> {
        self.find(full_name, reference).map(|b| b.sha)
    }

    /// The branch `name`: one of the directory, or a `slow-build-<x>`
    /// derived now or earlier.
    fn branch(&self, full_name: &str, name: &str) -> Option<Branch> {
        let branches = self.by_name.get(full_name)?;
        let key = (full_name.to_owned(), name.to_owned());
        if let Some(head) = self.pushes.lock().unwrap().get(&key).and_then(|p| p.last()) {
            return Some(head.clone());
        }
        if let Some(branch) = branches.get(name) {
            return Some(branch.clone());
        }
        let mut guard = self.derived.lock().unwrap();
        let derived = guard.entry(full_name.into()).or_default();
        if !derived.contains_key(name) {
            derived.insert(name.into(), derive(full_name, branches, name)?);
        }
        let found = derived.get(name).cloned();
        drop(guard);
        found
    }

    /// A branch, or the commit a full SHA or a unique prefix of 7+ names.
    fn find(&self, full_name: &str, reference: &str) -> Option<Branch> {
        if let Some(branch) = self.branch(full_name, reference) {
            return Some(branch);
        }
        if reference.len() < 7 || !reference.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let derived_guard = self.derived.lock().unwrap();
        let derived = derived_guard
            .get(full_name)
            .into_iter()
            .flat_map(BTreeMap::values);
        let pushes = self.pushes.lock().unwrap();
        let from_pushes = pushes
            .iter()
            .filter(|((repo, _), _)| repo == full_name)
            .flat_map(|(_, commits)| commits);
        let mut found = self.by_name[full_name]
            .values()
            .chain(derived)
            .chain(from_pushes)
            .filter(|b| b.sha.starts_with(reference));
        let branch = found.next()?;
        let unique = found
            .all(|other| other.sha == branch.sha)
            .then(|| branch.clone());
        drop(pushes);
        drop(derived_guard);
        unique
    }
}

impl Repos {
    /// Pushes a new commit to the head branch of the same-repository PR
    /// `pull`: its tree with a greeting no earlier head had. Returns the
    /// commit's SHA and greeting.
    fn push(&self, pull: &Pull) -> Option<(String, String)> {
        let head = self.branch(pull.repo, pull.head)?;
        let mut pushes = self.pushes.lock().unwrap();
        let commits = pushes
            .entry((pull.repo.to_owned(), pull.head.to_owned()))
            .or_default();
        let k = commits.len() + 1;
        let repo = pull.repo.rsplit('/').next().unwrap_or(pull.repo);
        let greeting = format!("{repo} from pull request {}, push {k}\n", pull.number);
        let mut files = head.files;
        files.insert(
            "greeting.txt".into(),
            File {
                contents: greeting.clone().into_bytes(),
                exec: false,
            },
        );
        let sha = commit_sha(pull.repo, &format!("{} push {k}", pull.head), &files);
        commits.push(Branch {
            sha: sha.clone(),
            files,
        });
        drop(pushes);
        Some((sha, greeting))
    }
}

/// The pull request `number` of `owner/repo`, if the fake serves one.
fn pull_of(owner: &str, repo: &str, number: &str) -> Option<&'static Pull> {
    let full_name = format!("{owner}/{repo}");
    PULLS
        .iter()
        .find(|p| p.repo == full_name && number.parse() == Ok(p.number))
}

/// A repository as a PR's `head.repo` or `base.repo` shows it; its id a
/// stable number of its name.
fn repo_json(full_name: &str) -> serde_json::Value {
    let hash = Sha1::digest(full_name.as_bytes());
    let id = u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]);
    let (owner, name) = full_name.split_once('/').unwrap_or(("", full_name));
    json!({"id": id, "name": name, "full_name": full_name, "owner": {"login": owner}})
}

/// `GET /repos/{owner}/{repo}/pulls/{number}`.
async fn pull_request(
    State(repos): State<Arc<Repos>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, number)): RepoRef,
) -> Response {
    let Some(pull) = pull_of(&owner, &repo, &number) else {
        return not_found("Not Found");
    };
    let default = repos.default_branch(pull.repo);
    let Some(base_head) = repos.branch(pull.repo, &default) else {
        return not_found("Not Found");
    };
    let (head_repo, head_sha) = match pull.fork {
        Some(fork) => (fork, commit_sha(fork, pull.head, &BTreeMap::new())),
        None => match repos.branch(pull.repo, pull.head) {
            Some(head) => (pull.repo, head.sha),
            None => return not_found("Not Found"),
        },
    };
    let base = base(&headers);
    let n = pull.number;
    let label = |full_name: &str, branch: &str| {
        format!(
            "{}:{branch}",
            full_name.split('/').next().unwrap_or_default()
        )
    };
    Json(json!({
        "url": format!("{base}/repos/{}/pulls/{n}", pull.repo),
        "html_url": format!("{base}/{}/pull/{n}", pull.repo),
        "number": n,
        "state": pull.state,
        "title": pull.title,
        "merged": pull.merged,
        "head": {
            "label": label(head_repo, pull.head),
            "ref": pull.head,
            "sha": head_sha,
            "repo": repo_json(head_repo),
        },
        "base": {
            "label": label(pull.repo, &default),
            "ref": default,
            "sha": base_head.sha,
            "repo": repo_json(pull.repo),
        },
    }))
    .into_response()
}

/// `POST /_stand/repos/{owner}/{repo}/pulls/{number}/push`.
async fn push(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, number)): RepoRef,
) -> Response {
    let Some(pull) = pull_of(&owner, &repo, &number) else {
        return not_found("Not Found");
    };
    if pull.fork.is_some() {
        let message = format!(
            "#{} is a fork's pull request: its head is not here",
            pull.number
        );
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"message": message})),
        )
            .into_response();
    }
    match repos.push(pull) {
        Some((sha, greeting)) => Json(json!({
            "number": pull.number,
            "ref": pull.head,
            "sha": sha,
            "greeting": greeting.trim_end(),
        }))
        .into_response(),
        None => not_found("Branch not found"),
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

/// The file of a branch directory naming the branch it derives from.
const BASE: &str = ".base";

/// The files of `branch` among `trees` (each with its base, if any, and its
/// own files): its base's, recursively, with its own over them.
fn based(
    full_name: &str,
    trees: &BTreeMap<String, (Option<String>, BTreeMap<String, File>)>,
    branch: &str,
    depth: usize,
) -> anyhow::Result<BTreeMap<String, File>> {
    let Some((base, own)) = trees.get(branch) else {
        bail!("{full_name}: no branch {branch} to derive from");
    };
    if depth > trees.len() {
        bail!("{full_name}: the bases of {branch} form a cycle");
    }
    let mut files = match base {
        Some(base) => based(full_name, trees, base, depth + 1)?,
        None => BTreeMap::new(),
    };
    files.extend(own.clone());
    Ok(files)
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
    hash.finalize().iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The GitHub App whose user authorization the fake serves: its client id
/// and client secret.
#[derive(Debug, Clone)]
pub struct App {
    pub client_id: String,
    pub client_secret: String,
}

/// The prefix of the codes the user authorization issues, so a search can
/// find one that leaked (GitHub's own codes have none).
pub const CODE_PREFIX: &str = "fakecode_";
/// The prefix of the user tokens it issues, GitHub's for a GitHub App's user
/// token.
pub const TOKEN_PREFIX: &str = "ghu_";

/// The user authorization's state: the codes not redeemed yet and the user
/// tokens issued, in memory.
#[derive(Default)]
struct Oauth {
    app: Option<App>,
    codes: Mutex<HashMap<String, Grant>>,
    tokens: Mutex<HashMap<String, String>>,
}

/// What a code was issued for.
struct Grant {
    login: String,
    redirect_uri: String,
    challenge: Option<String>,
}

/// The path of the demo client's metadata document (its client id is its
/// URL), and its `client_name`.
pub const DEMO_DOCUMENT: &str = "/clients/demo.json";
pub const DEMO_DOCUMENT_NAME: &str = "Sandcastle demo document client";
/// The paths of the documents that Sandcastle must refuse, each with what
/// is wrong with it.
pub const WRONG_DOCUMENTS: [(&str, &str); 6] = [
    (
        "/clients/wrong-client-id.json",
        "its client_id is another URL",
    ),
    (
        "/clients/unlisted-redirect.json",
        "its redirect_uris do not list the demo page",
    ),
    ("/clients/not-json.json", "it is not JSON"),
    (
        "/clients/too-large.json",
        "valid, but larger than Sandcastle's limit of 64 KiB",
    ),
    (
        "/clients/with-secret.json",
        "not a public client: a client_secret",
    ),
    (
        "/clients/secret-auth.json",
        "not a public client: token_endpoint_auth_method client_secret_basic",
    ),
];

/// The metadata document at `path` of the fake reached at `host`.
fn document(host: &str, path: &str) -> Option<Response> {
    let base = format!("http://{host}");
    let mut doc = json!({
        "client_id": format!("{base}{path}"),
        "client_name": DEMO_DOCUMENT_NAME,
        "redirect_uris": [format!("{base}/demo/callback")],
        "token_endpoint_auth_method": "none",
    });
    match path {
        DEMO_DOCUMENT => {}
        "/clients/wrong-client-id.json" => {
            doc["client_id"] = json!(format!("{base}{DEMO_DOCUMENT}"));
        }
        "/clients/unlisted-redirect.json" => {
            doc["redirect_uris"] = json!([format!("{base}/elsewhere/callback")]);
        }
        "/clients/not-json.json" => return Some("client_name: not JSON\n".into_response()),
        "/clients/too-large.json" => doc["padding"] = json!("x".repeat(70 * 1024)),
        "/clients/with-secret.json" => doc["client_secret"] = json!("a-secret-of-the-document"),
        "/clients/secret-auth.json" => {
            doc["token_endpoint_auth_method"] = json!("client_secret_basic");
        }
        _ => return None,
    }
    Some(Json(doc).into_response())
}

async fn client_document(headers: header::HeaderMap, UrlPath(name): UrlPath<String>) -> Response {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    document(host.unwrap_or("127.0.0.1"), &format!("/clients/{name}"))
        .unwrap_or_else(|| not_found("Not Found"))
}

/// The tampered release source's file `file` of the release tagged `tag`.
///
/// The tampered release source's file `file` of the release tagged `tag`,
/// in the layout of the binary the file names: `OpenTofu`'s (tag
/// `v<version>`, `tofu_<version>_…`) or Terraform's (tag `<version>`,
/// `terraform_<version>_…`). Its `…_SHA256SUMS` publishes, for each
/// platform's `…_<os>_<arch>.zip`, the SHA-256 of one archive, and that
/// archive's URL answers another (its executable altered); the archive
/// holds an executable named `tofu` or `terraform`. `None` for any other
/// file, or one under the other layout's tag.
#[must_use]
pub fn tampered(tag: &str, file: &str) -> Option<Vec<u8>> {
    const PLATFORMS: [&str; 4] = ["linux_amd64", "linux_arm64", "darwin_amd64", "darwin_arm64"];
    use sandcastle_core::binaries::{sha256, zip};
    let (binary, version) = if file.starts_with("terraform_") {
        ("terraform", tag)
    } else {
        ("tofu", tag.strip_prefix('v')?)
    };
    let archive =
        |exe: &str| zip(&[(binary, format!("#!/bin/sh\n# {exe} {version}\n").as_bytes())]);
    let name = |platform: &str| format!("{binary}_{version}_{platform}.zip");
    if file == format!("{binary}_{version}_SHA256SUMS") {
        let published = sha256(&archive(binary));
        let lines = PLATFORMS.map(|p| format!("{published}  {}\n", name(p)));
        return Some(lines.concat().into_bytes());
    }
    PLATFORMS
        .iter()
        .any(|p| file == name(p))
        .then(|| archive("tampered"))
}

async fn tampered_release(UrlPath((tag, file)): UrlPath<(String, String)>) -> Response {
    tampered(&tag, &file).map_or_else(|| not_found("Not Found"), IntoResponse::into_response)
}

pub fn router(repos: Repos) -> Router {
    router_with_app(repos, None, None)
}

/// The fake GitHub with the user authorization of `app`.
///
/// With `installation`, the deliveries of its issues' comments and the bot. Its
/// comments' routes include the collaborator permission read and the
/// `/_stand/comment-writes` switch (see the module's documentation).
pub fn router_with_app(
    repos: Repos,
    app: Option<App>,
    installation: Option<Installation>,
) -> Router {
    let start = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let comments = Arc::new(Comments {
        installation,
        posted: Mutex::default(),
        next_id: u64::try_from(start.as_millis()).unwrap_or(u64::MAX).into(),
        writes_refused: false.into(),
        deliveries: Mutex::default(),
        http: reqwest::Client::new(),
    });
    let comments = Router::new()
        .route(
            "/repos/{owner}/{repo}/issues/{number}/comments",
            get(list_comments).post(create_comment),
        )
        .route(
            "/repos/{owner}/{repo}/issues/comments/{comment_id}",
            axum::routing::patch(edit_comment),
        )
        .route(
            "/repos/{owner}/{repo}/collaborators/{username}/permission",
            get(permission),
        )
        .route("/_stand/comment-writes", get(writes).post(switch_writes))
        .route("/_stand/deliveries/{comment_id}", get(delivery))
        .route(
            "/{owner}/{repo}/issues/{number}",
            get(issue_page).post(issue_post),
        )
        .route(
            "/{owner}/{repo}/pull/{number}",
            get(issue_page).post(issue_post),
        )
        .with_state(comments);
    let oauth = Arc::new(Oauth {
        app,
        ..Default::default()
    });
    let authorize = get(authorize_page).post(authorize_decision);
    let oauth = Router::new()
        .route("/login/oauth/authorize", authorize)
        .route(
            "/login/oauth/access_token",
            axum::routing::post(access_token),
        )
        .route("/user", get(user))
        .route("/demo/callback", get(demo_callback))
        .route("/clients/{name}", get(client_document))
        .with_state(oauth);
    Router::new()
        .route("/repos/{owner}/{repo}", get(repository))
        .route("/repos/{owner}/{repo}/branches/{branch}", get(branch))
        .route("/repos/{owner}/{repo}/commits/{reference}", get(commit))
        .route("/repos/{owner}/{repo}/pulls/{number}", get(pull_request))
        .route(
            "/_stand/repos/{owner}/{repo}/pulls/{number}/push",
            axum::routing::post(push),
        )
        .route("/repos/{owner}/{repo}/tarball/{reference}", get(tarball))
        .route("/repos/{owner}/{repo}/contents/{*path}", get(contents))
        .route("/{owner}/{repo}/blob/{reference}/{*path}", get(blob))
        .route("/{owner}/{repo}/tree/{reference}", get(tree_root))
        .route("/{owner}/{repo}/tree/{reference}/", get(tree_root))
        .route("/{owner}/{repo}/tree/{reference}/{*path}", get(tree))
        .route(
            "/codeload/{owner}/{repo}/legacy.tar.gz/{reference}",
            get(download),
        )
        .route("/tampered-releases/{tag}/{file}", get(tampered_release))
        .route("/silent-releases/{*rest}", get(std::future::pending::<()>))
        .with_state(Arc::new(repos))
        .merge(oauth)
        .merge(comments)
}

async fn user(State(oauth): State<Arc<Oauth>>, headers: header::HeaderMap) -> Response {
    let presented = presented(&headers);
    let issued = oauth.tokens.lock().unwrap().get(presented).cloned();
    let login = issued.or_else(|| {
        let fixed = USERS.iter().find(|(_, token)| *token == presented);
        fixed.map(|(login, _)| login.to_string())
    });
    match login.and_then(|login| Some((USERS.iter().position(|(l, _)| *l == login)? + 1, login))) {
        Some((id, login)) => {
            Json(json!({"login": login, "id": id, "type": "User"})).into_response()
        }
        None => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"message": "Bad credentials"})),
        )
            .into_response(),
    }
}

/// Escapes text for HTML, in content and in attribute values.
#[must_use]
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body><h1>{title}</h1>{body}</body></html>"
    );
    (status, [(header::CACHE_CONTROL, "no-store")], Html(html)).into_response()
}

type Params = HashMap<String, String>;

/// The App the request names, or the page GitHub shows for another.
fn app_of<'a>(oauth: &'a Oauth, params: &Params) -> Result<&'a App, Response> {
    oauth
        .app
        .as_ref()
        .filter(|app| params.get("client_id") == Some(&app.client_id))
        .ok_or_else(|| {
            page(
                StatusCode::NOT_FOUND,
                "Not Found",
                "<p>No such application.</p>",
            )
        })
}

/// The user authorization page: a demo account to sign in as, or cancel.
async fn authorize_page(State(oauth): State<Arc<Oauth>>, Query(params): Query<Params>) -> Response {
    let app = match app_of(&oauth, &params) {
        Ok(app) => app,
        Err(page) => return page,
    };
    // shortcut: any redirect_uri is taken, where GitHub takes only the App's
    // callback URLs; check it once the fake knows the App's callback.
    if params.get("redirect_uri").is_none_or(String::is_empty) {
        return page(
            StatusCode::BAD_REQUEST,
            "Bad request",
            "<p>redirect_uri is missing.</p>",
        );
    }
    if params.contains_key("code_challenge")
        && params.get("code_challenge_method").map(String::as_str) != Some("S256")
    {
        return page(
            StatusCode::BAD_REQUEST,
            "Bad request",
            "<p>code_challenge_method must be S256.</p>",
        );
    }
    let hidden = ["client_id", "redirect_uri", "state", "code_challenge"]
        .iter()
        .filter_map(|name| params.get(*name).map(|value| (name, value)))
        .fold(String::new(), |mut out, (name, value)| {
            let _ = write!(
                out,
                "<input type=\"hidden\" name=\"{name}\" value=\"{}\">",
                escape(value)
            );
            out
        });
    let accounts = USERS.iter().fold(String::new(), |mut out, (login, _)| {
        let _ = write!(
            out,
            "<button name=\"login\" value=\"{login}\">Sign in as {login}</button> "
        );
        out
    });
    let body = format!(
        "<p>The GitHub App {} asks to know your account.</p><form method=\"post\" action=\"/login/oauth/authorize\">{hidden}{accounts}<button name=\"cancel\" value=\"1\">Cancel</button></form>",
        escape(&app.client_id)
    );
    page(StatusCode::OK, "Authorize the GitHub App", &body)
}

/// The person's choice: back to `redirect_uri` with a code and the state, or
/// with `access_denied`.
async fn authorize_decision(
    State(oauth): State<Arc<Oauth>>,
    Form(params): Form<Params>,
) -> Response {
    if let Err(page) = app_of(&oauth, &params) {
        return page;
    }
    let Some(redirect_uri) = params.get("redirect_uri") else {
        return page(
            StatusCode::BAD_REQUEST,
            "Bad request",
            "<p>redirect_uri is missing.</p>",
        );
    };
    let Ok(mut back) = reqwest::Url::parse(redirect_uri) else {
        return page(
            StatusCode::BAD_REQUEST,
            "Bad request",
            "<p>redirect_uri is no URL.</p>",
        );
    };
    let login = params
        .get("login")
        .filter(|l| USERS.iter().any(|(u, _)| u == *l));
    match login {
        Some(login) if !params.contains_key("cancel") => {
            let code = format!("{CODE_PREFIX}{}", random_hex(20));
            let grant = Grant {
                login: login.clone(),
                redirect_uri: redirect_uri.clone(),
                challenge: params.get("code_challenge").cloned(),
            };
            oauth.codes.lock().unwrap().insert(code.clone(), grant);
            back.query_pairs_mut().append_pair("code", &code);
        }
        _ => {
            back.query_pairs_mut()
                .append_pair("error", "access_denied")
                .append_pair("error_description", "The user has denied your application access.")
                .append_pair(
                    "error_uri",
                    "https://docs.github.com/apps/managing-oauth-apps/troubleshooting-authorization-request-errors/#access-denied",
                );
        }
    }
    if let Some(state) = params.get("state") {
        back.query_pairs_mut().append_pair("state", state);
    }
    (StatusCode::FOUND, [(header::LOCATION, back.to_string())]).into_response()
}

/// `n` random hexadecimal digits.
fn random_hex(n: usize) -> String {
    let mut bytes = vec![0u8; n.div_ceil(2)];
    getrandom::fill(&mut bytes).expect("the system's random source");
    let hex = bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    });
    hex[..n].into()
}

/// Redeems a code once for a user token, checking the App's credentials,
/// the `redirect_uri` the code was sent to and the PKCE verifier.
async fn access_token(
    State(oauth): State<Arc<Oauth>>,
    headers: header::HeaderMap,
    Form(params): Form<Params>,
) -> Response {
    let json = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("json"));
    let answer = |fields: &[(&str, &str)]| {
        if json {
            let map: serde_json::Map<String, serde_json::Value> = fields
                .iter()
                .map(|(k, v)| (k.to_string(), json!(v)))
                .collect();
            Json(map).into_response()
        } else {
            let mut form = reqwest::Url::parse("http://x/").unwrap();
            form.query_pairs_mut().extend_pairs(fields);
            let body = form.query().unwrap_or_default().to_owned();
            (
                [(header::CONTENT_TYPE, "application/x-www-form-urlencoded")],
                body,
            )
                .into_response()
        }
    };
    let refuse = |error: &str, description: &str| {
        answer(&[("error", error), ("error_description", description)])
    };
    let app_ok = oauth.app.as_ref().is_some_and(|app| {
        params.get("client_id") == Some(&app.client_id)
            && params.get("client_secret") == Some(&app.client_secret)
    });
    if !app_ok {
        return refuse(
            "incorrect_client_credentials",
            "The client_id and/or client_secret passed are incorrect.",
        );
    }
    // A code is redeemed once, whatever the outcome of its presentation.
    let code = params.get("code").map(String::as_str).unwrap_or_default();
    let Some(grant) = oauth.codes.lock().unwrap().remove(code) else {
        return refuse(
            "bad_verification_code",
            "The code passed is incorrect or expired.",
        );
    };
    if params
        .get("redirect_uri")
        .is_some_and(|r| *r != grant.redirect_uri)
    {
        return refuse(
            "redirect_uri_mismatch",
            "The redirect_uri MUST match the registered callback URL for this application.",
        );
    }
    if let Some(challenge) = &grant.challenge {
        let verifier = params.get("code_verifier").map(String::as_str);
        if verifier.map(sandcastle_core::pkce::s256).as_ref() != Some(challenge) {
            return refuse(
                "bad_verification_code",
                "The code passed is incorrect or expired.",
            );
        }
    }
    let token = format!("{TOKEN_PREFIX}{}", random_hex(36));
    oauth
        .tokens
        .lock()
        .unwrap()
        .insert(token.clone(), grant.login);
    answer(&[
        ("access_token", &token),
        ("token_type", "bearer"),
        ("scope", ""),
    ])
}

/// The stand's demo redirect page: what the authorization sent back.
async fn demo_callback(Query(params): Query<Params>) -> Response {
    let shown = |name: &str| escape(params.get(name).map_or("", String::as_str));
    let body = if params.contains_key("error") {
        format!(
            "<p>error: <code id=\"error\">{}</code></p><p>error_description: <span id=\"error_description\">{}</span></p><p>state: <code id=\"state\">{}</code></p>",
            shown("error"),
            shown("error_description"),
            shown("state")
        )
    } else {
        format!(
            "<p>code: <code id=\"code\">{}</code></p><p>state: <code id=\"state\">{}</code></p>",
            shown("code"),
            shown("state")
        )
    };
    page(StatusCode::OK, "Sandcastle demo client", &body)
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
    if !repos.by_name.contains_key(&format!("{owner}/{repo}")) {
        return not_found("Not Found");
    }
    Json(json!({
        "full_name": format!("{owner}/{repo}"),
        "name": repo,
        "default_branch": repos.default_branch(&format!("{owner}/{repo}")),
    }))
    .into_response()
}

/// The files under `path` at a ref, listed with their contents.
async fn tree(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, reference, path)): UrlPath<(String, String, String, String)>,
) -> Response {
    tree_page(&repos, &owner, &repo, &reference, &path)
}

/// The repository's root: every file of the commit.
async fn tree_root(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, reference)): RepoRef,
) -> Response {
    tree_page(&repos, &owner, &repo, &reference, "")
}

fn tree_page(repos: &Repos, owner: &str, repo: &str, reference: &str, path: &str) -> Response {
    let full_name = format!("{owner}/{repo}");
    if !repos.by_name.contains_key(&full_name) {
        return not_found("Not Found");
    }
    let Some(b) = repos.find(&full_name, reference) else {
        return not_found("Not Found");
    };
    let dir = match path.trim_matches('/') {
        "" => String::new(),
        p => format!("{p}/"),
    };
    let files = b.files.iter().filter(|(p, _)| p.starts_with(&dir)).fold(
        String::new(),
        |mut out, (p, f)| {
            let text = String::from_utf8_lossy(&f.contents);
            let _ = write!(
                out,
                "<h2>{}</h2><pre>{}</pre>",
                escape(&p[dir.len()..]),
                escape(&text)
            );
            out
        },
    );
    if files.is_empty() {
        return not_found("Not Found");
    }
    let title = format!("{full_name} at {}: {}", b.sha, escape(&dir));
    page(StatusCode::OK, &title, &files)
}

/// The file `path` at `ref` (else the default branch), raw.
async fn contents(
    State(repos): State<Arc<Repos>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, path)): UrlPath<(String, String, String)>,
    Query(q): Query<Params>,
) -> Response {
    let raw = headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.contains("application/vnd.github.raw"));
    if !raw {
        let message = "this fake serves contents only as application/vnd.github.raw+json";
        return (
            StatusCode::NOT_ACCEPTABLE,
            Json(json!({"message": message})),
        )
            .into_response();
    }
    let full_name = format!("{owner}/{repo}");
    if !repos.by_name.contains_key(&full_name) {
        return not_found("Not Found");
    }
    let reference = q
        .get("ref")
        .cloned()
        .unwrap_or_else(|| repos.default_branch(&full_name));
    let Some(b) = repos.find(&full_name, &reference) else {
        return not_found("Not Found");
    };
    let path = path.trim_matches('/');
    if let Some(f) = b.files.get(path) {
        return (
            [(header::CONTENT_TYPE, "application/vnd.github.raw+json")],
            f.contents.clone(),
        )
            .into_response();
    }
    // a directory: each entry right under it, a file or a directory
    let mut entries = BTreeMap::new();
    for p in b.files.keys() {
        if let Some(rest) = p.strip_prefix(path).and_then(|r| r.strip_prefix('/')) {
            let (name, kind) = match rest.split_once('/') {
                Some((dir, _)) => (dir, "dir"),
                None => (rest, "file"),
            };
            entries.insert(name.to_owned(), kind);
        }
    }
    if entries.is_empty() {
        return not_found("Not Found");
    }
    let listing: Vec<_> = entries
        .into_iter()
        .map(|(name, kind)| json!({"name": name, "path": format!("{path}/{name}"), "type": kind}))
        .collect();
    Json(listing).into_response()
}

/// The page of the file `path` at a ref, with its contents.
async fn blob(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, reference, path)): UrlPath<(String, String, String, String)>,
) -> Response {
    let full_name = format!("{owner}/{repo}");
    let path = path.trim_matches('/');
    let found = repos
        .by_name
        .contains_key(&full_name)
        .then(|| repos.find(&full_name, &reference))
        .flatten()
        .and_then(|b| Some((b.files.get(path)?.contents.clone(), b.sha)));
    let Some((contents, sha)) = found else {
        return not_found("Not Found");
    };
    let title = format!("{full_name} at {sha}: {}", escape(path));
    let body = format!("<pre>{}</pre>", escape(&String::from_utf8_lossy(&contents)));
    page(StatusCode::OK, &title, &body)
}

async fn branch(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, name)): RepoRef,
) -> Response {
    let full_name = format!("{owner}/{repo}");
    if !repos.by_name.contains_key(&full_name) {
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
    if !repos.by_name.contains_key(&full_name) {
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
    if !repos.by_name.contains_key(&format!("{owner}/{repo}")) {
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

/// The demo repository whose issues the stand comments on, and its issues
/// (number, title), each with a page `/{ISSUE_REPO}/issues/{number}`.
pub const ISSUE_REPO: &str = "demo/hello";
pub const ISSUES: [(u64, &str); 2] = [
    (1, "Try Sandcastle from a comment"),
    (2, "Another issue to comment on"),
];
/// When the merged PR was merged.
const MERGED_AT: &str = "2026-01-01T00:00:00Z";
/// Sandcastle's bot account: the bot of the stand's GitHub App, author
/// (`type: Bot`) of every comment written with its installation's token.
pub const BOT_LOGIN: &str = "sandcastle-stand[bot]";
const BOT_ID: u64 = 1000;
/// Demo bots (`type: Bot`) and their tokens: accounts any demo user can post
/// as, on the issue page or with the token.
pub const BOTS: [(&str, &str); 1] = [("demo-bot[bot]", "ghs_fake_demo_bot_0123456789abcdefgh")];
/// The demo account that opened the issues.
const ISSUE_AUTHOR: &str = "demo-approver";

/// The App's installation on the demo repositories.
///
/// The App's installation on the demo repositories: the URL it delivers
/// webhooks to, the secret it signs them with (`X-Hub-Signature-256`), and
/// the installation's token, with which Sandcastle writes as [`BOT_LOGIN`].
#[derive(Debug, Clone)]
pub struct Installation {
    pub webhook_url: String,
    pub webhook_secret: String,
    pub token: String,
}

/// The issues' comments, in memory, and the deliveries of their events.
struct Comments {
    installation: Option<Installation>,
    /// Every comment, in the order created.
    posted: Mutex<Vec<Comment>>,
    /// The next comment's id. shortcut: comments live as long as the
    /// process; ids start at the start's Unix time in milliseconds, so a
    /// restarted fake never gives an id again (a receipt's request id);
    /// keep comments on disk if a walk needs them across a restart.
    next_id: std::sync::atomic::AtomicU64,
    /// Whether the installation's token's comment writes are refused (503).
    writes_refused: std::sync::atomic::AtomicBool,
    /// Each comment's last delivery, the exact bytes sent.
    deliveries: Mutex<std::collections::HashMap<u64, Vec<u8>>>,
    http: reqwest::Client,
}

#[derive(Debug, Clone)]
struct Comment {
    id: u64,
    number: u64,
    login: String,
    body: String,
    created_at: String,
    updated_at: String,
}

fn now() -> String {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    sandcastle_core::staging::rfc3339(std::time::Duration::from_secs(since.as_secs()))
}

/// The token of `Authorization: Bearer <token>` (or `token <token>`).
fn presented(headers: &header::HeaderMap) -> &str {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("token "))
        })
        .unwrap_or_default()
}

/// The base URL of the fake as the request reached it (`Host`).
fn base(headers: &header::HeaderMap) -> String {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    format!("http://{}", host.unwrap_or("127.0.0.1"))
}

/// A demo account or the bot as GitHub shows a user.
fn account(login: &str) -> serde_json::Value {
    let id = USERS.iter().position(|(l, _)| *l == login).map_or_else(
        || {
            BOTS.iter()
                .position(|(l, _)| *l == login)
                .map_or(BOT_ID, |i| 2001 + i as u64)
        },
        |i| i as u64 + 1,
    );
    let kind = if login.ends_with("[bot]") {
        "Bot"
    } else {
        "User"
    };
    json!({"login": login, "id": id, "type": kind})
}

fn comment_json(base: &str, c: &Comment) -> serde_json::Value {
    json!({
        "id": c.id,
        "node_id": format!("IC_{}", c.id),
        "url": format!("{base}/repos/{ISSUE_REPO}/issues/comments/{}", c.id),
        "html_url": format!("{base}{}#issuecomment-{}", page_path(c.number), c.id),
        "issue_url": format!("{base}/repos/{ISSUE_REPO}/issues/{}", c.number),
        "body": c.body,
        "user": account(&c.login),
        "created_at": c.created_at,
        "updated_at": c.updated_at,
    })
}

/// The pull request of [`ISSUE_REPO`] numbered `number`.
fn pull(number: u64) -> Option<&'static Pull> {
    PULLS.iter().find(|p| p.number == number)
}

/// The path of the page of the issue or PR `number` of [`ISSUE_REPO`].
fn page_path(number: u64) -> String {
    let kind = if pull(number).is_some() {
        "pull"
    } else {
        "issues"
    };
    format!("/{ISSUE_REPO}/{kind}/{number}")
}

/// The title of a known issue or PR of `owner/repo`.
fn issue_title(owner: &str, repo: &str, number: &str) -> Option<(u64, &'static str)> {
    let number: u64 = number.parse().ok()?;
    let issues = ISSUES.iter().copied();
    let pulls = PULLS.iter().map(|p| (p.number, p.title));
    let (_, title) = issues.chain(pulls).find(|(n, _)| *n == number)?;
    (format!("{owner}/{repo}") == ISSUE_REPO).then_some((number, title))
}

impl Comments {
    /// The author of a comment written with the request's token: a demo
    /// account's or bot's, or the installation's (the bot). shortcut: the user
    /// tokens the authorization issues (`ghu_`) write no comments.
    fn author(&self, headers: &header::HeaderMap) -> Option<String> {
        let token = presented(headers);
        if self.installation.as_ref().is_some_and(|i| i.token == token) {
            return Some(BOT_LOGIN.into());
        }
        let user = USERS.iter().chain(&BOTS).find(|(_, t)| *t == token);
        user.map(|(login, _)| login.to_string())
    }

    fn refused(&self) -> bool {
        self.writes_refused
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether `login`, the bot of the installation, is refused its writes.
    fn refuses(&self, login: &str) -> bool {
        login == BOT_LOGIN && self.refused()
    }

    fn create(&self, base: &str, number: u64, login: &str, body: &str) -> Comment {
        let at = now();
        let comment = Comment {
            id: self
                .next_id
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst),
            number,
            login: login.into(),
            body: body.into(),
            created_at: at.clone(),
            updated_at: at,
        };
        self.posted.lock().unwrap().push(comment.clone());
        self.deliver(base, "created", &comment, login, None);
        comment
    }

    /// Delivers the `issue_comment` event `action` of `comment` by `sender`,
    /// as GitHub does, in the background: its JSON signed over the exact
    /// bytes sent. Nothing is delivered without an installation; a failed
    /// delivery is logged, not retried.
    fn deliver(
        &self,
        base: &str,
        action: &str,
        comment: &Comment,
        sender: &str,
        from: Option<&str>,
    ) {
        let Some(installation) = self.installation.clone() else {
            return;
        };
        let count = self
            .posted
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.number == comment.number)
            .count();
        let (owner, name) = ISSUE_REPO.split_once('/').unwrap_or_default();
        let pull = pull(comment.number);
        let title = ISSUES.iter().find(|(n, _)| *n == comment.number);
        let title = pull.map(|p| p.title).or_else(|| title.map(|(_, t)| *t));
        let mut payload = json!({
            "action": action,
            "issue": {
                "id": comment.number,
                "node_id": format!("I_{}", comment.number),
                "number": comment.number,
                "title": title.unwrap_or_default(),
                "state": pull.map_or("open", |p| p.state),
                "url": format!("{base}/repos/{ISSUE_REPO}/issues/{}", comment.number),
                "html_url": format!("{base}{}", page_path(comment.number)),
                "user": account(ISSUE_AUTHOR),
                "comments": count,
            },
            "comment": comment_json(base, comment),
            "repository": {
                "id": 1,
                "node_id": "R_1",
                "name": name,
                "full_name": ISSUE_REPO,
                "private": false,
                "owner": {"login": owner, "id": 100, "type": "Organization"},
                "html_url": format!("{base}/{ISSUE_REPO}"),
                "url": format!("{base}/repos/{ISSUE_REPO}"),
            },
            "sender": account(sender),
            "installation": {"id": 1, "node_id": "MDIzOkludGVncmF0aW9uSW5zdGFsbGF0aW9uMQ=="},
        });
        if let Some(pull) = pull {
            let n = pull.number;
            payload["issue"]["pull_request"] = json!({
                "url": format!("{base}/repos/{ISSUE_REPO}/pulls/{n}"),
                "html_url": format!("{base}/{ISSUE_REPO}/pull/{n}"),
                "diff_url": format!("{base}/{ISSUE_REPO}/pull/{n}.diff"),
                "patch_url": format!("{base}/{ISSUE_REPO}/pull/{n}.patch"),
                "merged_at": pull.merged.then_some(MERGED_AT),
            });
        }
        if let Some(from) = from {
            payload["changes"] = json!({"body": {"from": from}});
        }
        let body = serde_json::to_vec(&payload).expect("JSON");
        let mut deliveries = self.deliveries.lock().unwrap();
        deliveries.insert(comment.id, body.clone());
        drop(deliveries);
        let signed =
            sandcastle_core::webhook::signature(installation.webhook_secret.as_bytes(), &body);
        let guid = random_hex(32);
        let guid = format!(
            "{}-{}-{}-{}-{}",
            &guid[..8],
            &guid[8..12],
            &guid[12..16],
            &guid[16..20],
            &guid[20..]
        );
        let (http, id, action) = (self.http.clone(), comment.id, action.to_owned());
        tokio::spawn(async move {
            let sent = http
                .post(&installation.webhook_url)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::USER_AGENT, "GitHub-Hookshot/fake")
                .header(sandcastle_core::webhook::EVENT_HEADER, "issue_comment")
                .header(sandcastle_core::webhook::DELIVERY_HEADER, &guid)
                .header(sandcastle_core::webhook::SIGNATURE_HEADER, signed)
                .body(body)
                .send()
                .await;
            let outcome = match sent {
                Ok(answer) => answer.status().to_string(),
                Err(e) => format!("failed: {e}"),
            };
            eprintln!("delivery {guid}: issue_comment {action} of comment {id}: {outcome}");
        });
    }
}

/// GitHub's limit on a comment's body, in characters: a longer one is
/// refused 422 and not stored, so that a delivery (an edit's carries the
/// old body too) stays well within what serve takes.
pub const MAX_COMMENT_CHARS: usize = 65536;

fn too_long(body: &str) -> bool {
    body.chars().count() > MAX_COMMENT_CHARS
}

/// The body of a comment request, `{"body": …}`, or GitHub's 422 (none, or
/// one over [`MAX_COMMENT_CHARS`]).
/// The `body` of a comment's JSON request. As GitHub, the request is read as
/// JSON whatever its `Content-Type` (curl's `-d` sends a form's).
fn comment_body(request: &[u8]) -> Result<String, Response> {
    let refused = |message: serde_json::Value| {
        Err((StatusCode::UNPROCESSABLE_ENTITY, Json(message)).into_response())
    };
    let Ok(request) = serde_json::from_slice::<serde_json::Value>(request) else {
        let message = json!({"message": "Problems parsing JSON"});
        return Err((StatusCode::BAD_REQUEST, Json(message)).into_response());
    };
    match request.get("body").and_then(|b| b.as_str()) {
        Some(body) if too_long(body) => refused(json!({
            "message": "Validation Failed",
            "errors": [{
                "resource": "IssueComment",
                "code": "unprocessable",
                "field": "data",
                "message": format!("Body is too long (maximum is {MAX_COMMENT_CHARS} characters)"),
            }],
        })),
        Some(body) => Ok(body.to_owned()),
        None => refused(json!({"message": "Invalid request.\n\n\"body\" wasn't supplied."})),
    }
}

fn bad_credentials() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"message": "Bad credentials"})),
    )
        .into_response()
}

fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"message": "Service Unavailable"})),
    )
        .into_response()
}

/// `GET /repos/{owner}/{repo}/collaborators/{username}/permission`: the
/// permission of a login on [`ISSUE_REPO`], for any token the fake knows.
async fn permission(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, login)): RepoRef,
) -> Response {
    if comments.author(&headers).is_none() {
        return bad_credentials();
    }
    let bot = login == BOT_LOGIN || BOTS.iter().any(|(b, _)| *b == login);
    let known = ISSUE_REPO_PERMISSIONS.iter().find(|(l, _)| *l == login);
    let permission = match known {
        Some((_, permission)) => permission,
        None if bot => "none",
        None => return not_found("Not Found"),
    };
    if format!("{owner}/{repo}") != ISSUE_REPO {
        return not_found("Not Found");
    }
    let user = account(&login);
    Json(json!({"permission": permission, "role_name": permission, "user": user})).into_response()
}

/// `GET /_stand/comment-writes`: whether the bot's comment writes are
/// refused.
async fn writes(State(comments): State<Arc<Comments>>) -> Response {
    Json(json!({"refused": comments.refused()})).into_response()
}

/// `GET /_stand/deliveries/{comment_id}`: the exact bytes of the last
/// delivery of the comment's event, 404 when none was sent.
async fn delivery(
    State(comments): State<Arc<Comments>>,
    UrlPath(comment_id): UrlPath<u64>,
) -> Response {
    let deliveries = comments.deliveries.lock().unwrap();
    deliveries.get(&comment_id).map_or_else(
        || {
            let message = format!("no delivery of comment {comment_id}");
            (StatusCode::NOT_FOUND, Json(json!({"message": message}))).into_response()
        },
        |body| ([(header::CONTENT_TYPE, "application/json")], body.clone()).into_response(),
    )
}

/// `POST /_stand/comment-writes`: the form `refused=true|false` switches the
/// refusal; with a local `back`, 303 there, else the state as JSON.
async fn switch_writes(
    State(comments): State<Arc<Comments>>,
    Form(params): Form<Params>,
) -> Response {
    let refused = match params.get("refused").map(String::as_str) {
        Some("true") => true,
        Some("false") => false,
        _ => {
            let message = "refused must be true or false";
            return (StatusCode::BAD_REQUEST, Json(json!({"message": message}))).into_response();
        }
    };
    comments
        .writes_refused
        .store(refused, std::sync::atomic::Ordering::SeqCst);
    // a local path only: no other site, and `/\` is `//` to a browser
    match params.get("back") {
        Some(back)
            if back.starts_with('/') && !back.starts_with("//") && !back.starts_with("/\\") =>
        {
            (StatusCode::SEE_OTHER, [(header::LOCATION, back.clone())]).into_response()
        }
        _ => Json(json!({"refused": refused})).into_response(),
    }
}

/// `POST /repos/{owner}/{repo}/issues/{number}/comments`.
async fn create_comment(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, number)): RepoRef,
    request: axum::body::Bytes,
) -> Response {
    let Some(login) = comments.author(&headers) else {
        return bad_credentials();
    };
    if comments.refuses(&login) {
        return unavailable();
    }
    let Some((number, _)) = issue_title(&owner, &repo, &number) else {
        return not_found("Not Found");
    };
    let body = match comment_body(&request) {
        Ok(body) => body,
        Err(refusal) => return refusal,
    };
    let base = base(&headers);
    let comment = comments.create(&base, number, &login, &body);
    (StatusCode::CREATED, Json(comment_json(&base, &comment))).into_response()
}

/// `GET /repos/{owner}/{repo}/issues/{number}/comments`: a page of them,
/// oldest first (`per_page`, default 30, at most 100; `page` from 1).
async fn list_comments(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, number)): RepoRef,
    Query(params): Query<Params>,
) -> Response {
    let number_of = |name: &str, default: usize| {
        let given = params.get(name).and_then(|v| v.parse::<usize>().ok());
        given.filter(|n| *n > 0).unwrap_or(default)
    };
    let (per_page, page) = (number_of("per_page", 30).min(100), number_of("page", 1));
    let Some((number, _)) = issue_title(&owner, &repo, &number) else {
        return not_found("Not Found");
    };
    let base = base(&headers);
    let all = comments.posted.lock().unwrap();
    let listed: Vec<_> = all
        .iter()
        .filter(|c| c.number == number)
        .skip((page - 1).saturating_mul(per_page))
        .take(per_page)
        .map(|c| comment_json(&base, c))
        .collect();
    drop(all);
    Json(listed).into_response()
}

/// `PATCH /repos/{owner}/{repo}/issues/comments/{comment_id}`. shortcut:
/// only its author edits a comment (403 for anyone else), where GitHub lets
/// collaborators with write access edit others' too.
async fn edit_comment(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, id)): RepoRef,
    request: axum::body::Bytes,
) -> Response {
    let Some(login) = comments.author(&headers) else {
        return bad_credentials();
    };
    if comments.refuses(&login) {
        return unavailable();
    }
    let body = match comment_body(&request) {
        Ok(body) => body,
        Err(refusal) => return refusal,
    };
    let edited = {
        let mut all = comments.posted.lock().unwrap();
        let found = all
            .iter_mut()
            .find(|c| format!("{owner}/{repo}") == ISSUE_REPO && Some(c.id) == id.parse().ok());
        let Some(comment) = found else {
            return not_found("Not Found");
        };
        if comment.login != login {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"message": "Resource not accessible by personal access token"})),
            )
                .into_response();
        }
        let from = std::mem::replace(&mut comment.body, body);
        comment.updated_at = now();
        let edited = (comment.clone(), from);
        drop(all);
        edited
    };
    let base = base(&headers);
    comments.deliver(&base, "edited", &edited.0, &login, Some(&edited.1));
    Json(comment_json(&base, &edited.0)).into_response()
}

/// `GET /{owner}/{repo}/issues/{number}` and `…/pull/{number}`: the page of
/// the issue or PR, its comments and a form to post one as a demo account.
async fn issue_page(
    State(comments): State<Arc<Comments>>,
    UrlPath((owner, repo, number)): RepoRef,
) -> Response {
    let Some((number, title)) = issue_title(&owner, &repo, &number) else {
        return page(StatusCode::NOT_FOUND, "Not Found", "<p>No such issue.</p>");
    };
    let all = comments.posted.lock().unwrap();
    let shown = all
        .iter()
        .filter(|c| c.number == number)
        .fold(String::new(), |mut out, c| {
            let _ = write!(
                out,
                "<li id=\"issuecomment-{id}\"><b class=\"author\">{}</b> <code class=\"id\">{id}</code><pre class=\"body\">{}</pre></li>",
                escape(&c.login),
                escape(&c.body),
                id = c.id
            );
            out
        });
    drop(all);
    let accounts = USERS
        .iter()
        .chain(&BOTS)
        .fold(String::new(), |mut out, (login, _)| {
            let _ = write!(out, "<option value=\"{login}\">{login}</option>");
            out
        });
    let refused = comments.refused();
    let (state, flipped) = if refused {
        ("refused", "false")
    } else {
        ("allowed", "true")
    };
    let switch = format!(
        "<p id=\"writes\">Sandcastle's comment writes: {state}</p><form method=\"post\" action=\"/_stand/comment-writes\"><input type=\"hidden\" name=\"refused\" value=\"{flipped}\"><input type=\"hidden\" name=\"back\" value=\"{}\"><button>{}</button></form>",
        page_path(number),
        if refused { "Allow" } else { "Refuse" }
    );
    let head = pull(number).map_or(String::new(), |p| {
        format!("<p id=\"pull\">head {}, {}</p>", escape(p.head), p.state)
    });
    let body = format!(
        "{switch}<p>{ISSUE_REPO}#{number}</p>{head}<ol id=\"comments\">{shown}</ol><form method=\"post\"><label>As <select name=\"login\">{accounts}</select></label><br><textarea name=\"body\" rows=\"4\" cols=\"60\"></textarea><br><button>Comment</button></form>"
    );
    page(StatusCode::OK, &escape(title), &body)
}

/// The page's form: a comment as the chosen demo account, then back to the
/// page.
async fn issue_post(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, number)): RepoRef,
    Form(params): Form<Params>,
) -> Response {
    let Some((number, _)) = issue_title(&owner, &repo, &number) else {
        return page(StatusCode::NOT_FOUND, "Not Found", "<p>No such issue.</p>");
    };
    let login = params
        .get("login")
        .filter(|l| USERS.iter().chain(&BOTS).any(|(u, _)| u == *l));
    let (Some(login), Some(body)) = (login, params.get("body")) else {
        return page(
            StatusCode::BAD_REQUEST,
            "Bad request",
            "<p>A demo account and a body are needed.</p>",
        );
    };
    if too_long(body) {
        return page(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Body is too long",
            &format!("<p>A comment is at most {MAX_COMMENT_CHARS} characters.</p>"),
        );
    }
    comments.create(&base(&headers), number, login, body);
    (
        StatusCode::SEE_OTHER,
        [(header::LOCATION, page_path(number))],
    )
        .into_response()
}

#[cfg(test)]
mod tests;
