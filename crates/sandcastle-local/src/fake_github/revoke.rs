//! The stand's revocation of installation tokens: one issued, by its id, or
//! the next execution's token minted, as it is issued.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path as UrlPath, State},
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{request::not_found, tokens::Tokens};

/// `POST /_stand/tokens/{id}/revoke`: the token of that id (as
/// `/_stand/tokens` numbers them, from 1) is refused 401 `Bad credentials`
/// from now on, as GitHub refuses a revoked one → `{id, revoked: true}`;
/// 404 for no such id.
pub(super) async fn revoke(
    State(tokens): State<Arc<Tokens>>,
    UrlPath(id): UrlPath<usize>,
) -> Response {
    let mut record = tokens.record.lock().unwrap();
    let Some(issued) = id.checked_sub(1).and_then(|i| record.issued.get_mut(i)) else {
        return not_found("Not Found");
    };
    issued.revoked = true;
    drop(record);
    Json(json!({"id": id, "revoked": true})).into_response()
}

/// `POST /_stand/tokens/revoke-next`: arms the revocation of the next
/// execution's token minted (limited to repositories, `contents: read`
/// alone), as it is issued; any other token (one of the App's own uses)
/// neither takes nor disarms it → `{revoke_next: true}`.
pub(super) async fn revoke_next(State(tokens): State<Arc<Tokens>>) -> Response {
    tokens.record.lock().unwrap().revoke_next = true;
    Json(json!({"revoke_next": true})).into_response()
}
