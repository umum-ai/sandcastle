//! The switch that refuses the bot's comment writes (`/_stand/comment-writes`).

use std::sync::Arc;

use axum::{
    Json,
    extract::{Form, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{comments::Comments, request::Params};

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
