//! The GitHub App's user authorization: a code the app exchanges once for a
//! user token.

use super::*;

const CLIENT_ID: &str = "Iv23.stand-app";
const SECRET: &str = "the-stand-apps-client-secret-42";
const CALLBACK: &str = "http://127.0.0.1:9/oauth/callback";
const VERIFIER: &str = "a-verifier-of-sandcastle-0123456789-abcdefghij";

/// The fake GitHub with its App, served in the test process: its base URL.
async fn fake_with_app() -> String {
    use sandcastle_local::fake_github::{App, router_with_app};
    let repos = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
    let app = App {
        client_id: CLIENT_ID.into(),
        client_secret: SECRET.into(),
    };
    let router = router_with_app(
        Repos::load(&repos).unwrap(),
        Some(app),
        None,
        std::sync::Arc::new(sandcastle_core::clock::ManualClock::new(
            std::time::Duration::from_secs(1_800_000_000),
        )),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    base
}

/// A browser at the user authorization `url` that signs in as `login`: the
/// code GitHub sends it back with, after checking the state.
async fn sign_in(url: &str, login: &str) -> String {
    let browser = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let page = browser.get(url).send().await.unwrap();
    assert_eq!(page.status(), 200);
    assert!(page.text().await.unwrap().contains(login));
    let url = reqwest::Url::parse(url).unwrap();
    let mut fields: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    fields.push(("login".into(), login.into()));
    let mut action = url.clone();
    action.set_query(None);
    let back = browser.post(action).form(&fields).send().await.unwrap();
    assert_eq!(back.status(), 302);
    let location = reqwest::Url::parse(back.headers()["location"].to_str().unwrap()).unwrap();
    assert!(location.as_str().starts_with(CALLBACK), "{location}");
    let params: std::collections::HashMap<_, _> = location.query_pairs().into_owned().collect();
    assert_eq!(params["state"], "st");
    params["code"].clone()
}

#[tokio::test]
async fn the_user_authorization_gives_a_code_that_the_app_exchanges_once_for_a_user_token() {
    use sandcastle_core::pkce::s256;
    let base = fake_with_app().await;
    let github = HttpGitHub::new(&base).with_app(&base, CLIENT_ID, SECRET);
    let url = github
        .authorize_url("st", &s256(VERIFIER), CALLBACK)
        .unwrap();
    let parsed = reqwest::Url::parse(&url).unwrap();
    assert_eq!(parsed.path(), "/login/oauth/authorize");
    let params: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
    assert_eq!(params["client_id"], CLIENT_ID);
    assert_eq!(params["redirect_uri"], CALLBACK);
    assert_eq!(params["code_challenge"], s256(VERIFIER));
    assert_eq!(params["code_challenge_method"], "S256");

    let code = sign_in(&url, "demo-agent").await;
    assert!(code.starts_with("fakecode_"), "{code}");
    let token = github
        .exchange_code(&code, VERIFIER, CALLBACK)
        .await
        .unwrap();
    assert!(token.starts_with("ghu_"), "{token}");
    assert_eq!(
        github.user(&token).await.unwrap().as_deref(),
        Some("demo-agent")
    );
    // a code is redeemed once
    let error = format!(
        "{:#}",
        github
            .exchange_code(&code, VERIFIER, CALLBACK)
            .await
            .unwrap_err()
    );
    assert!(error.contains("bad_verification_code"), "{error}");

    // GitHub's 200 with an error: a code it never issued, a wrong verifier,
    // another redirect_uri, a wrong secret; no error shows a secret or a code
    let wrong_secret = HttpGitHub::new(&base).with_app(&base, CLIENT_ID, "not-the-secret");
    for (github, code, verifier, redirect, error) in [
        (
            &github,
            "fakecode_never_issued".to_owned(),
            VERIFIER,
            CALLBACK,
            "bad_verification_code",
        ),
        (
            &github,
            sign_in(&url, "demo-outsider").await,
            "another-verifier-0123456789-abcdefghijklmn",
            CALLBACK,
            "bad_verification_code",
        ),
        (
            &github,
            sign_in(&url, "demo-agent").await,
            VERIFIER,
            "http://127.0.0.1:9/other",
            "redirect_uri_mismatch",
        ),
        (
            &wrong_secret,
            sign_in(&url, "demo-agent").await,
            VERIFIER,
            CALLBACK,
            "incorrect_client_credentials",
        ),
    ] {
        let message = format!(
            "{:#}",
            github
                .exchange_code(&code, verifier, redirect)
                .await
                .unwrap_err()
        );
        assert!(message.contains(error), "{message}");
        for hidden in [code.as_str(), verifier, SECRET, "not-the-secret"] {
            assert!(!message.contains(hidden), "{message}");
        }
    }
    // without an App there is no user authorization
    let plain = HttpGitHub::new(&base);
    assert!(
        plain
            .authorize_url("st", &s256(VERIFIER), CALLBACK)
            .is_err()
    );
    assert!(
        plain
            .exchange_code("fakecode_x", VERIFIER, CALLBACK)
            .await
            .is_err()
    );
}
