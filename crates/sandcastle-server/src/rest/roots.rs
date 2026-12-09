//! `GET /v1/roots/{owner}/{repo}/{number}`: a PR's roots, read without its
//! reply, by an approver or an account of `allow` (the route's guard); and
//! `POST /v1/root-locks/{owner}/{repo}/{root}/unlock`, an approver's
//! release of a root's hold.

use axum::{
    Extension, Json,
    extract::{Path, State, rejection::PathRejection},
    http::HeaderMap,
};
use sandcastle_core::{
    basis::Basis,
    ops::request_id,
    roots::{RootUnlocked, RootsStatus},
};

use super::{Answer, Rest, refusal, sender};
use crate::Account;

/// Releases a root's hold as the account of the request (approvers only),
/// the `Idempotency-Key` its request id: what was released.
pub(super) async fn unlock(
    State(rest): State<Rest>,
    account: Option<Extension<Account>>,
    headers: HeaderMap,
    path: Result<Path<(String, String, String)>, PathRejection>,
) -> Answer<RootUnlocked> {
    let sender = sender(account.as_ref(), &headers, None)?;
    let Path((owner, repo, root)) = path.map_err(|e| refusal("invalid_path", e.body_text()))?;
    let request = format!("{}-{}", sender.surface, request_id(&sender)?);
    let repo = format!("{owner}/{repo}");
    let unlocked = rest
        .ops
        .unlock_root(sender.actor, &repo, &root, None, &request);
    Ok(Json(unlocked.await?))
}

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
