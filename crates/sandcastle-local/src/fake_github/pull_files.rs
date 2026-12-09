//! A pull request's changed files (`GET /repos/…/pulls/{number}/files`): the
//! difference from the merge base of its base branch and its head to the
//! tree of its head now.

use std::{fmt::Write as _, sync::Arc};

use axum::{
    Json,
    extract::{Path as UrlPath, Query, State},
    http::header,
    response::{IntoResponse, Response},
};
use serde_json::json;
use sha1::{Digest, Sha1};

use super::{
    Pull, Repos,
    compare::diff,
    repos::{Branch, File},
    request::{Params, RepoRef, base, not_found, paging},
};

/// The most files GitHub lists of a pull request, over all pages: those
/// past it are never listed.
const LIMIT: usize = 3000;

/// A file a pull request changes, as GitHub lists it.
pub(super) struct Change {
    pub(super) filename: String,
    /// `added`, `removed`, `modified` or `renamed`.
    status: &'static str,
    /// Its path at the base, for a file renamed.
    previous: Option<String>,
    pub(super) additions: usize,
    pub(super) deletions: usize,
    /// The SHA of its blob: at the head, or at the base for a file removed.
    sha: String,
}

impl Repos {
    /// The base branch of `pull`: its own, else its repository's default
    /// branch now.
    pub(super) fn pull_base(&self, pull: &Pull) -> String {
        pull.base
            .map_or_else(|| self.default_branch(pull.repo), str::to_owned)
    }

    /// The head commit of the same-repository PR `pull` now: its head at
    /// the move that merged it, else its head branch, or the last head of a
    /// branch deleted.
    pub(super) fn pull_head(&self, pull: &Pull) -> Option<Branch> {
        let key = (pull.repo.to_owned(), pull.number);
        if let Some(head) = self.refs.lock().unwrap().merged.get(&key) {
            return Some(head.clone());
        }
        if pull.head_deleted {
            return self.by_name.get(pull.repo)?.get(pull.head).cloned();
        }
        self.branch(pull.repo, pull.head)
    }
}

/// A file's blob SHA, as git names it.
fn blob_sha(file: &File) -> String {
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", file.contents.len()));
    hash.update(&file.contents);
    hash.finalize().iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn lines(file: &File) -> usize {
    String::from_utf8_lossy(&file.contents).lines().count()
}

/// What changes from `base` to `head`, by filename: a path only at the head
/// is added, one only at the base removed, one in both with other bytes or
/// another exec bit modified; a removed path whose exact bytes and exec bit
/// an added path has is that path, renamed (each removed and each added file
/// paired once, in path order).
pub(super) fn changes(base: &Branch, head: &Branch) -> Vec<Change> {
    let mut added: Vec<_> = (head.files.iter())
        .filter(|(path, _)| !base.files.contains_key(*path))
        .map(Some)
        .collect();
    let mut all = Vec::new();
    for (path, old) in &base.files {
        let change = |status, new: &File, previous: Option<String>| Change {
            filename: path.clone(),
            status,
            previous,
            additions: 0,
            deletions: 0,
            sha: blob_sha(new),
        };
        match head.files.get(path) {
            Some(new) if new.contents == old.contents && new.exec == old.exec => {}
            Some(new) => {
                let text = |f: &File| String::from_utf8_lossy(&f.contents).into_owned();
                let lines = diff(&text(old), &text(new));
                let count = |prefix: &str| lines.lines().filter(|l| l.starts_with(prefix)).count();
                all.push(Change {
                    additions: count("+ "),
                    deletions: count("- "),
                    ..change("modified", new, None)
                });
            }
            None => {
                let same = |f: &File| f.contents == old.contents && f.exec == old.exec;
                let paired = added.iter_mut().find(|a| a.is_some_and(|(_, f)| same(f)));
                match paired.and_then(Option::take) {
                    Some((to, new)) => all.push(Change {
                        filename: to.clone(),
                        ..change("renamed", new, Some(path.clone()))
                    }),
                    None => all.push(Change {
                        deletions: lines(old),
                        ..change("removed", old, None)
                    }),
                }
            }
        }
    }
    for (path, new) in added.into_iter().flatten() {
        all.push(Change {
            filename: path.clone(),
            status: "added",
            previous: None,
            additions: lines(new),
            deletions: 0,
            sha: blob_sha(new),
        });
    }
    all.sort_by(|a, b| a.filename.cmp(&b.filename));
    all
}

/// The head commit of the PR `pull` now and its repository: a fork's head
/// branch when the fake serves that fork, else none.
pub(super) fn served_head(repos: &Repos, pull: &Pull) -> Option<(&'static str, Branch)> {
    match pull.fork {
        Some(fork) => Some((fork, repos.branch(fork, pull.head)?)),
        None => Some((pull.repo, repos.pull_head(pull)?)),
    }
}

impl Repos {
    /// The commit the PR `pull` compares its changes from, as GitHub does:
    /// the one kept at the move that merged it, else the merge base of its
    /// base branch and its head ([`Repos::merge_base`]; the base branch now
    /// when they share none), so that what only the base changed is not the
    /// PR's. `None` when a branch it names is missing.
    pub(super) fn compare_base(&self, pull: &Pull) -> Option<Branch> {
        let key = (pull.repo.to_owned(), pull.number);
        if let Some(from) = self.refs.lock().unwrap().merged_from.get(&key) {
            return Some(from.clone());
        }
        let base_ref = self.pull_base(pull);
        let tip = self.branch(pull.repo, &base_ref)?;
        let head_repo = pull.fork.unwrap_or(pull.repo);
        Some((self.merge_base(pull.repo, &base_ref, head_repo, pull.head)).unwrap_or(tip))
    }
}

/// The changes of the PR `pull` now, as GitHub compares a PR: from
/// [`Repos::compare_base`] to its head. shortcut: a fork's PR whose fork
/// the fake does not serve lists none, its head being no commit here.
/// `None` when a branch it names is missing.
pub(super) fn pull_changes(repos: &Repos, pull: &Pull) -> Option<Vec<Change>> {
    let base = repos.compare_base(pull)?;
    let Some((_, head)) = served_head(repos, pull) else {
        return pull.fork.map(|_| Vec::new());
    };
    Some(changes(&base, &head))
}

/// `GET /repos/{owner}/{repo}/pulls/{number}/files`: a page of the PR's
/// files by filename (`per_page`, default 30, at most 100; `page` from 1),
/// at most [`LIMIT`] over all pages, with the `Link` header of the next and
/// last pages, as GitHub does; 404 for no such PR.
pub(super) async fn pull_files(
    State(repos): State<Arc<Repos>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, number)): RepoRef,
    Query(params): Query<Params>,
) -> Response {
    let full_name = format!("{owner}/{repo}");
    let pull = number
        .parse()
        .ok()
        .and_then(|n| repos.states.pull(&full_name, n));
    let Some((pull, mut all)) = pull.and_then(|p| Some((p, pull_changes(&repos, p)?))) else {
        return not_found("Not Found");
    };
    let head = served_head(&repos, pull).map_or_else(String::new, |(_, b)| b.sha);
    all.truncate(LIMIT);
    let (per_page, page) = paging(&params);
    let base = base(&headers);
    let url = |path: &str, kind: &str| format!("{base}/{full_name}/{kind}/{head}/{path}");
    let listed: Vec<_> = (all.iter())
        .skip((page - 1).saturating_mul(per_page))
        .take(per_page)
        .map(|c| {
            let mut file = json!({
                "sha": c.sha,
                "filename": c.filename,
                "status": c.status,
                "additions": c.additions,
                "deletions": c.deletions,
                "changes": c.additions + c.deletions,
                "blob_url": url(&c.filename, "blob"),
                "raw_url": url(&c.filename, "raw"),
                "contents_url": format!("{base}/repos/{full_name}/contents/{}?ref={head}", c.filename),
            });
            if let Some(previous) = &c.previous {
                file["previous_filename"] = previous.as_str().into();
            }
            file
        })
        .collect();
    let mut response = Json(listed).into_response();
    let last = all.len().div_ceil(per_page);
    if page < last {
        let link = |k: usize, rel: &str| {
            format!(
                "<{base}/repos/{full_name}/pulls/{number}/files?per_page={per_page}&page={k}>; rel=\"{rel}\""
            )
        };
        let value = format!("{}, {}", link(page + 1, "next"), link(last, "last"));
        response
            .headers_mut()
            .insert(header::LINK, value.parse().expect("a header value"));
    }
    response
}
