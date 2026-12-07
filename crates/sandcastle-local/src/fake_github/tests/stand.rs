//! The Google Cloud stand's mode: its credential and its demo tokens.

use base64::Engine;

use super::*;

const CREDENTIAL: &str = "the stand's credential";
const AGENT_TOKEN: &str = "gho_random_agent_token";

fn on_stand() -> Router {
    let app = App {
        client_id: "Iv23.x".into(),
        client_secret: "the-secret".into(),
    };
    let tokens = format!("demo-agent {AGENT_TOKEN}\ndemo-approver gho_random_approver");
    let stand = Stand::new(CREDENTIAL.into(), &tokens).unwrap();
    let clock = std::sync::Arc::new(sandcastle_core::clock::ManualClock::new(START));
    let installed = Some(installation("http://127.0.0.1:9/github/webhook"));
    router_with_stand(demo(), Some(app), installed, clock, Some(stand))
}

/// `Authorization: Basic` of `user:password`.
fn basic(user_password: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(user_password);
    format!("Basic {encoded}")
}

/// The stand's controls, its sign-in form and its comment form, read and
/// posted: refused without the credential (or with another password),
/// served with it under any user name; the API stays open.
#[tokio::test]
async fn the_stands_controls_and_forms_require_its_credential() {
    let router = on_stand();
    let authorize = "/login/oauth/authorize?client_id=Iv23.x&redirect_uri=http%3A%2F%2Fx%2Fcb";
    let gated = [
        ("GET", "/_stand/api-reads", "", StatusCode::OK),
        ("POST", "/_stand/api-reads", "refused=false", StatusCode::OK),
        ("GET", authorize, "", StatusCode::OK),
        (
            "POST",
            "/login/oauth/authorize",
            "client_id=Iv23.x&redirect_uri=http%3A%2F%2Fx%2Fcb&login=demo-agent",
            StatusCode::FOUND,
        ),
        ("GET", "/demo/hello/issues/1", "", StatusCode::OK),
        (
            "POST",
            "/demo/hello/issues/1",
            "login=demo-agent&body=hi",
            StatusCode::SEE_OTHER,
        ),
    ];
    for (method, path, form, served) in gated {
        let request = || post(path).method(method);
        for auth in [None, Some(basic("any:not it"))] {
            let mut refused = request();
            if let Some(auth) = auth {
                refused = refused.header(header::AUTHORIZATION, auth);
            }
            let response = router
                .clone()
                .oneshot(refused.body(Body::from(form)).unwrap())
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{method} {path}"
            );
            let challenge = response.headers().get(header::WWW_AUTHENTICATE).unwrap();
            assert_eq!(challenge, r#"Basic realm="sandcastle-stand""#);
        }
        let with = request().header(
            header::AUTHORIZATION,
            basic(&format!("anyone:{CREDENTIAL}")),
        );
        let (status, _, body) = call(&router, with, form).await;
        assert_eq!(status, served, "{method} {path}: {body}");
    }
    let (status, _) = get_from(router, "/repos/demo/hello").await;
    assert_eq!(status, StatusCode::OK);
}

/// On the stand, a demo account's token is the tokens file's: it
/// authenticates and writes as that account; the fixed one is unknown.
#[tokio::test]
async fn the_stands_tokens_replace_the_fixed_ones() {
    let router = on_stand();
    let (status, _, body) = call(&router, api("GET", "/user", AGENT_TOKEN), "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""login":"demo-agent""#), "{body}");
    let comments = "/repos/demo/hello/issues/1/comments";
    let (status, _, body) = call(
        &router,
        api("POST", comments, AGENT_TOKEN),
        r#"{"body":"a"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body.contains(r#""login":"demo-agent""#), "{body}");
    for path in ["/user", comments] {
        let (status, ..) = call(&router, api("GET", path, USERS[0].1), "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    for wrong in ["demo-agent", "someone gho_x", "demo-agent "] {
        assert!(Stand::new(CREDENTIAL.into(), wrong).is_err(), "{wrong}");
    }
}
