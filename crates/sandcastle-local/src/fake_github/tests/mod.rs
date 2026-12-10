//! The fake GitHub's unit tests, by what they test, and the helpers they
//! share.

use std::{collections::BTreeMap, path::PathBuf};

use axum::{
    body::Body,
    http::{StatusCode, header},
};
use http_body_util::BodyExt;
use tower::ServiceExt;

use super::*;

mod app;
mod comments;
mod contents;
mod drift;
mod git;
mod hooks;
mod kept;
mod kept_merges;
mod oauth;
mod pull_events;
mod pull_files;
mod pull_page;
mod pulls;
mod repositories;
mod revoke;
mod scopes;
mod slow;
mod stand;
mod states;

/// The test clocks' start.
const START: std::time::Duration = std::time::Duration::from_hours(500_000);
const APP_ID: &str = "4242";
/// The App's key pair (private, public), made once for every test.
static APP_KEY: std::sync::LazyLock<(String, String)> =
    std::sync::LazyLock::new(|| crate::secrets::app_key_pair().unwrap());

/// The App's installation, delivering to `webhook_url`.
fn installation(webhook_url: &str) -> Installation {
    Installation {
        webhook_url: webhook_url.into(),
        webhook_secret: "the secret".into(),
        app_id: APP_ID.into(),
        public_key: APP_KEY.1.clone(),
        token_lifetime: TOKEN_LIFETIME,
    }
}

/// A JWT of the App `iss` signed with the private key `key`, issued a minute
/// before `now` and expiring nine minutes after.
fn jwt(iss: &str, key: &str, now: std::time::Duration) -> String {
    use jsonwebtoken::{Algorithm, EncodingKey, Header};
    let now = now.as_secs();
    let claims = serde_json::json!({"iat": now - 60, "exp": now + 540, "iss": iss});
    let key = EncodingKey::from_rsa_pem(key.as_bytes()).unwrap();
    jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &key).unwrap()
}

/// A new installation token of `router`, minted as the App at `now`.
async fn installation_token(router: &Router, now: std::time::Duration) -> String {
    let request = axum::http::Request::post("/app/installations/1/access_tokens").header(
        header::AUTHORIZATION,
        format!("Bearer {}", jwt(APP_ID, &APP_KEY.0, now)),
    );
    let request = request.body(Body::empty()).unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    body["token"].as_str().unwrap().to_owned()
}

fn api(method: &str, path: &str, token: &str) -> axum::http::request::Builder {
    axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
}

fn demo() -> Repos {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
    Repos::load(&dir).unwrap()
}

async fn get(path: &str) -> (StatusCode, Vec<u8>) {
    get_from(router(demo()), path).await
}

async fn get_from(router: Router, path: &str) -> (StatusCode, Vec<u8>) {
    let request = axum::http::Request::get(path).body(Body::empty()).unwrap();
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    (
        status,
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
}

/// The fake with an App, and a request to it: status, location, body.
fn with_app() -> Router {
    let app = App {
        client_id: "Iv23.x".into(),
        client_secret: "the-secret".into(),
    };
    router_with_app(
        demo(),
        Some(app),
        None,
        std::sync::Arc::new(sandcastle_core::clock::ManualClock::new(
            std::time::Duration::from_hours(500_000),
        )),
    )
}

async fn call(
    router: &Router,
    request: axum::http::request::Builder,
    body: &str,
) -> (StatusCode, String, String) {
    let request = request.body(Body::from(body.to_owned())).unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let location = response.headers().get(header::LOCATION);
    let location = location.map_or("", |l| l.to_str().unwrap()).to_owned();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, location, String::from_utf8(body.to_vec()).unwrap())
}

fn post(path: &str) -> axum::http::request::Builder {
    axum::http::Request::post(path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
}

/// The files of a tarball the fake answers: path → (mode, contents).
async fn tarball(
    router: Router,
    owner_repo: &str,
    reference: &str,
) -> BTreeMap<String, (u32, String)> {
    let (status, body) = get_from(
        router,
        &format!("/codeload/{owner_repo}/legacy.tar.gz/{reference}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reference}");
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(body.as_slice()));
    let mut files = BTreeMap::new();
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let path = entry.path().unwrap().to_string_lossy().into_owned();
        let path = path.split_once('/').unwrap().1.to_owned();
        let mode = entry.header().mode().unwrap();
        let mut text = String::new();
        std::io::Read::read_to_string(&mut entry, &mut text).unwrap();
        files.insert(path, (mode, text));
    }
    files
}
