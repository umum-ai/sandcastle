//! The fake GitHub of a stand, and the clients' calls to `serve`.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use axum::{
    Router,
    body::Body,
    extract::Request,
    http::{Method, StatusCode},
    middleware::{Next, from_fn},
    response::IntoResponse,
};
use sandcastle_core::clock::SystemClock;
use sandcastle_local::fake_github::{App, Repos, router_with_app};
use sandcastle_server::auth::{ACCESS_TOKEN, TOKEN_EXCHANGE};
use serde_json::Value;

use super::{CONFIG, TWO_INSTALLATIONS, read_state, secrets, two_installations};
use crate::{
    common::{installation, router::send},
    stand::ROOT,
};

/// The fake GitHub of the demo repositories and the control repository
/// holding [`CONFIG`], the App installed: its router, served, and its URL.
pub async fn github(
    routes: Router,
    dir: &Path,
    mint_down: Arc<AtomicBool>,
    forbidden: Arc<AtomicBool>,
) -> (Router, String) {
    let control = dir.join("control/demo/control/main");
    std::fs::create_dir_all(&control).unwrap();
    std::fs::write(control.join("sandcastle.yaml"), CONFIG).unwrap();
    let two = dir.join("control/demo/control").join(TWO_INSTALLATIONS);
    std::fs::create_dir_all(&two).unwrap();
    std::fs::write(two.join("sandcastle.yaml"), two_installations()).unwrap();
    let named = dir.join("control/demo/control").join(secrets::UNREACHABLE);
    std::fs::create_dir_all(&named).unwrap();
    std::fs::write(named.join("sandcastle.yaml"), secrets::unreachable()).unwrap();
    let built = dir
        .join("control/demo/control")
        .join(secrets::BUILD_UNREACHABLE);
    std::fs::create_dir_all(&built).unwrap();
    std::fs::write(built.join("sandcastle.yaml"), secrets::build_unreachable()).unwrap();
    let shared = dir
        .join("control/demo/control")
        .join(read_state::READ_STATE);
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("sandcastle.yaml"), read_state::problematic()).unwrap();
    super::roots::platform(&dir.join("control"));
    let repos = Repos::load(&Path::new(ROOT).join("demo/repos")).unwrap();
    let repos = repos
        .with(Repos::load(&dir.join("control")).unwrap())
        .unwrap();
    let app = App {
        client_id: "Iv23.test".into(),
        client_secret: "app secret".into(),
    };
    let installation = installation("http://127.0.0.1:1/github/webhook".into());
    // the App's JWTs are signed on the system's clock (HttpGitHub's)
    let fake = router_with_app(repos, Some(app), Some(installation), Arc::new(SystemClock));
    let fake = fake
        .merge(routes)
        .layer(from_fn(move |request: Request, next: Next| {
            let down = mint_down.load(Ordering::SeqCst)
                && request.method() == Method::POST
                && request.uri().path().starts_with("/app/installations/")
                && request.uri().path().ends_with("/access_tokens");
            let forbid = forbidden.load(Ordering::SeqCst)
                && request.uri().path().contains("/tarball/")
                && request.headers().contains_key("authorization");
            async move {
                if down {
                    return (StatusCode::SERVICE_UNAVAILABLE, "unavailable").into_response();
                }
                if forbid {
                    let message = r#"{"message": "Resource not accessible by integration"}"#;
                    return (StatusCode::FORBIDDEN, message).into_response();
                }
                next.run(request).await
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let served = fake.clone();
    tokio::spawn(async move { axum::serve(listener, served).await });
    (fake, url)
}

/// `method path` of `router` over REST with `token`: the status and JSON.
pub async fn rest(
    router: &Router,
    method: &str,
    path: &str,
    token: &str,
    body: Value,
) -> (u16, Value) {
    let request = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let (status, body) = send(router.clone(), request).await;
    (
        status,
        serde_json::from_str(&body).unwrap_or(Value::String(body)),
    )
}

/// A Sandcastle token for the GitHub token `github`, by token exchange.
pub async fn exchange(router: &Router, github: &str) -> String {
    let form = format!(
        "grant_type={TOKEN_EXCHANGE}&subject_token={github}&subject_token_type={ACCESS_TOKEN}"
    );
    let request = axum::http::Request::post("/oauth/token")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(form))
        .unwrap();
    let (status, body) = send(router.clone(), request).await;
    assert_eq!(status, 200, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    body["access_token"].as_str().unwrap().into()
}
