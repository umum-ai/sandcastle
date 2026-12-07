//! The App's delivery log over the API, as GitHub documents it (JWT only),
//! and its stand page and redelivery control.

use std::{fmt::Write as _, sync::Arc};

use axum::{
    Json,
    extract::{Form, Path as UrlPath, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{
    comments::Comments,
    escape,
    hook_log::summary,
    page::page,
    request::{Params, base, local, not_found, wants_json},
};

/// `GET /app/hook/deliveries` with the App's JWT: a page of the log's last
/// three days, newest first (`per_page`, default 30, at most 100), from the
/// entry `cursor` names, with a `Link` of `rel="next"` when more remain.
pub(super) async fn list(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    Query(params): Query<Params>,
) -> Response {
    if let Err(refused) = comments.tokens.verify(&headers) {
        return refused;
    }
    let per_page = params.get("per_page").and_then(|v| v.parse::<usize>().ok());
    let per_page = per_page.filter(|n| *n > 0).unwrap_or(30).min(100);
    // the cursor is the id of the first entry of the page
    let cursor = match params.get("cursor").map(|c| c.parse::<u64>()) {
        None => u64::MAX,
        Some(Ok(id)) => id,
        Some(Err(_)) => {
            let message = json!({"message": "Invalid cursor"});
            return (StatusCode::UNPROCESSABLE_ENTITY, Json(message)).into_response();
        }
    };
    let mut entries: Vec<(u64, Value)> = comments
        .log
        .listed(false, |e| (e.id, summary(e)))
        .into_iter()
        .filter(|(id, _)| *id <= cursor)
        .take(per_page + 1)
        .collect();
    let next = (entries.len() > per_page).then(|| entries.remove(per_page).0);
    let page: Vec<Value> = entries.into_iter().map(|(_, v)| v).collect();
    let mut response = Json(page).into_response();
    if let Some(next) = next {
        let link = format!(
            "<{}/app/hook/deliveries?per_page={per_page}&cursor={next}>; rel=\"next\"",
            base(&headers)
        );
        response
            .headers_mut()
            .insert(header::LINK, link.parse().expect("a header value"));
    }
    response
}

/// `GET /app/hook/deliveries/{id}` with the App's JWT: the entry with its
/// request and response; 404 for one not in the last three days.
pub(super) async fn one(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath(id): UrlPath<String>,
) -> Response {
    if let Err(refused) = comments.tokens.verify(&headers) {
        return refused;
    }
    let found = id.parse().ok().and_then(|id| comments.log.detail(id));
    found.map_or_else(|| not_found("Not Found"), |e| Json(e).into_response())
}

/// `POST /app/hook/deliveries/{id}/attempts` with the App's JWT: 202, and
/// the entry's request is sent again exactly, a new entry of the same
/// `guid` marked `redelivery`; 404 for one not in the last three days.
pub(super) async fn attempts(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath(id): UrlPath<String>,
) -> Response {
    if let Err(refused) = comments.tokens.verify(&headers) {
        return refused;
    }
    let Some(sent) = id.parse().ok().and_then(|id| comments.log.sent(id, false)) else {
        return not_found("Not Found");
    };
    comments.log.send(sent, true);
    (StatusCode::ACCEPTED, Json(json!({}))).into_response()
}

/// `GET /_stand/hook-deliveries`: every entry of the log, newest first (the
/// comment its payload names too): a page with a button to redeliver each,
/// or JSON with `Accept: application/json`.
pub(super) async fn stand_page(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
) -> Response {
    let entries = comments.log.listed(true, |e| {
        let mut value = summary(e);
        let payload = serde_json::from_slice::<Value>(&e.sent.body).unwrap_or_default();
        value["comment_id"] = payload["comment"]["id"].clone();
        value
    });
    if wants_json(&headers) {
        return ([(header::CACHE_CONTROL, "no-store")], Json(entries)).into_response();
    }
    let rows = entries.iter().fold(String::new(), |mut out, e| {
        let _ = write!(
            out,
            "<tr class=\"delivery\"><td class=\"id\">{id}</td><td class=\"guid\">{}</td><td class=\"at\">{}</td><td class=\"action\">{} {}</td><td class=\"comment\">{}</td><td class=\"status\">{}</td><td class=\"redelivery\">{}</td><td><form method=\"post\" action=\"/_stand/hook-deliveries/{id}/redeliver\"><input type=\"hidden\" name=\"back\" value=\"/_stand/hook-deliveries\"><button>Redeliver</button></form></td></tr>",
            escape(e["guid"].as_str().unwrap_or_default()),
            e["delivered_at"].as_str().unwrap_or_default(),
            e["event"].as_str().unwrap_or_default(),
            e["action"].as_str().unwrap_or_default(),
            e["comment_id"],
            escape(e["status"].as_str().unwrap_or_default()),
            e["redelivery"],
            id = e["id"],
        );
        out
    });
    let body = format!(
        "<p>Newest first. A redelivery sends the request exactly as first sent, the same guid.</p><table><tr><th>id</th><th>guid</th><th>delivered at</th><th>event</th><th>comment</th><th>status</th><th>redelivery</th><th></th></tr>{rows}</table>"
    );
    page(StatusCode::OK, "The App's webhook deliveries", &body)
}

/// `POST /_stand/hook-deliveries/{id}/redeliver`: the entry's request sent
/// again exactly as first sent, as GitHub's redelivery, whatever its age;
/// 303 to a local `back`, else 202 `{id, guid}`; 404 for no such entry.
pub(super) async fn stand_redeliver(
    State(comments): State<Arc<Comments>>,
    UrlPath(id): UrlPath<String>,
    Form(params): Form<Params>,
) -> Response {
    let Some(sent) = id.parse().ok().and_then(|id| comments.log.sent(id, true)) else {
        return not_found("Not Found");
    };
    let guid = sent.guid.clone();
    comments.log.send(sent, true);
    local(&params).map_or_else(
        || (StatusCode::ACCEPTED, Json(json!({"id": id, "guid": guid}))).into_response(),
        |back| (StatusCode::SEE_OTHER, [(header::LOCATION, back)]).into_response(),
    )
}
