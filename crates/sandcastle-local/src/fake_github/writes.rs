//! The stand's switches: one refuses the bot's comment writes
//! (`/_stand/comment-writes`), the other the API reads (`/_stand/api-reads`).

use std::sync::{Arc, atomic::Ordering};

use axum::{
    Json,
    extract::{Form, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{
    comments::Comments,
    request::{Params, local},
};

/// `GET /_stand/comment-writes`: whether the bot's comment writes are
/// refused.
pub(super) async fn writes(State(comments): State<Arc<Comments>>) -> Response {
    Json(json!({"refused": comments.refused()})).into_response()
}

/// `POST /_stand/comment-writes`: the form `refused=true|false` switches the
/// refusal; with a local `back`, 303 there, else the state as JSON.
pub(super) async fn switch_writes(
    State(comments): State<Arc<Comments>>,
    Form(params): Form<Params>,
) -> Response {
    switch(&params, |refused| {
        comments.writes_refused.store(refused, Ordering::SeqCst);
    })
}

/// `GET /_stand/api-reads`: whether the API reads are refused.
pub(super) async fn reads(State(comments): State<Arc<Comments>>) -> Response {
    Json(json!({"refused": comments.tokens.reads_refused()})).into_response()
}

/// `POST /_stand/api-reads`: the form `refused=true|false` switches the
/// refusal of the API reads; with a local `back`, 303 there, else the state
/// as JSON.
pub(super) async fn switch_reads(
    State(comments): State<Arc<Comments>>,
    Form(params): Form<Params>,
) -> Response {
    switch(&params, |refused| {
        comments
            .tokens
            .reads_refused
            .store(refused, Ordering::SeqCst);
    })
}

/// Sets a switch to the form's `refused`: 400 for another value.
fn switch(params: &Params, set: impl FnOnce(bool)) -> Response {
    let refused = match params.get("refused").map(String::as_str) {
        Some("true") => true,
        Some("false") => false,
        _ => {
            let message = "refused must be true or false";
            return (StatusCode::BAD_REQUEST, Json(json!({"message": message}))).into_response();
        }
    };
    set(refused);
    local(params).map_or_else(
        || Json(json!({"refused": refused})).into_response(),
        |back| (StatusCode::SEE_OTHER, [(header::LOCATION, back)]).into_response(),
    )
}
