//! `GET /v1/roots/{owner}/{repo}/{number}`: a PR's roots, read without its
//! reply, by an approver or an account of `allow` (the route's guard).

use axum::{
    Json,
    extract::{Path, State, rejection::PathRejection},
};
use sandcastle_core::{basis::Basis, roots::RootsStatus};

use super::{Answer, Rest, refusal};

pub(super) async fn status(
    State(rest): State<Rest>,
    path: Result<Path<(String, String, u64)>, PathRejection>,
) -> Answer<RootsStatus> {
    let Path((owner, repo, number)) = path.map_err(|e| refusal("invalid_path", e.body_text()))?;
    let basis = Basis {
        repo: format!("{owner}/{repo}"),
        number,
    };
    Ok(Json(rest.ops.roots_status(&basis).await?))
}
