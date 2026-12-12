//! A repository, its branches and commits, and the tarball of a ref
//! (`/repos/…/tarball/…` and its codeload download).

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Json,
    extract::{Form, Path as UrlPath, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{
    Repos,
    repos::File,
    request::{Params, Repo, RepoRef, not_found},
};

pub(super) fn no_commit(reference: &str) -> Response {
    let message = format!("No commit found for SHA: {reference}");
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"message": message})),
    )
        .into_response()
}

pub(super) async fn repository(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo)): Repo,
) -> Response {
    if !repos.by_name.contains_key(&format!("{owner}/{repo}")) {
        return not_found("Not Found");
    }
    Json(json!({
        "full_name": format!("{owner}/{repo}"),
        "name": repo,
        "private": false,
        "default_branch": repos.default_branch(&format!("{owner}/{repo}")),
        "node_id": super::refs::node_id(&format!("{owner}/{repo}")),
    }))
    .into_response()
}

/// `POST /_stand/repos/{owner}/{repo}/default-branch`: the form `branch=<name>`,
/// a branch directory of the repository, becomes its default branch (in
/// memory, over the file of default branches) → `{full_name,
/// default_branch, sha}`; 404 for an unknown repository, 422 `{message}`
/// for another branch name.
pub(super) async fn move_default(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo)): Repo,
    Form(params): Form<Params>,
) -> Response {
    let full_name = format!("{owner}/{repo}");
    if !repos.by_name.contains_key(&full_name) {
        return not_found("Not Found");
    }
    let branch = params.get("branch").map_or("", String::as_str);
    let Some(sha) = repos.move_default(&full_name, branch) else {
        let message = format!("{full_name} has no branch '{branch}'");
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"message": message})),
        )
            .into_response();
    };
    Json(json!({"full_name": full_name, "default_branch": branch, "sha": sha})).into_response()
}

pub(super) async fn branch(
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

pub(super) async fn commit(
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

pub(super) async fn tarball(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, reference)): RepoRef,
) -> Response {
    if !repos.by_name.contains_key(&format!("{owner}/{repo}")) {
        return not_found("Not Found");
    }
    let location = format!("/codeload/{owner}/{repo}/legacy.tar.gz/{reference}");
    (StatusCode::FOUND, [(header::LOCATION, location)]).into_response()
}

pub(super) async fn download(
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
