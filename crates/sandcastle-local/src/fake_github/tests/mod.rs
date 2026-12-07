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

mod comments;
mod contents;
mod oauth;
mod pulls;
mod states;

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
            std::time::Duration::from_secs(1_800_000_000),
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
