//! The Client ID Metadata Documents of the stand's demo clients
//! (`/clients/{name}`).

use axum::{
    Json,
    extract::Path as UrlPath,
    http::header,
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::request::not_found;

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

pub(super) async fn client_document(
    headers: header::HeaderMap,
    UrlPath(name): UrlPath<String>,
) -> Response {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    document(host.unwrap_or("127.0.0.1"), &format!("/clients/{name}"))
        .unwrap_or_else(|| not_found("Not Found"))
}
