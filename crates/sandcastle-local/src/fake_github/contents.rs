//! The files of a ref: their contents (`/repos/…/contents/…`) and the web
//! pages of a directory (`…/tree/…`) and of a file (`…/blob/…`).

use std::{collections::BTreeMap, fmt::Write as _, sync::Arc};

use axum::{
    Json,
    extract::{Path as UrlPath, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{
    Repos, escape,
    page::page,
    request::{Params, RepoRef, not_found},
};

/// The files under `path` at a ref, listed with their contents.
pub(super) async fn tree(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, reference, path)): UrlPath<(String, String, String, String)>,
) -> Response {
    tree_page(&repos, &owner, &repo, &reference, &path)
}

/// The repository's root: every file of the commit.
pub(super) async fn tree_root(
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
pub(super) async fn contents(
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
pub(super) async fn blob(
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
