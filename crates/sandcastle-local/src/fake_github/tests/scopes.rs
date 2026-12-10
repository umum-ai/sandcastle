//! Installation tokens scoped by the mint's `repositories` and
//! `permissions`: what the mint takes and answers, what the guard refuses
//! past a scope, and how `/_stand/tokens` shows it.

use std::sync::Arc;

use sandcastle_core::clock::ManualClock;
use serde_json::{Value, json};

use super::*;

const HELLO_READ: &str = r#"{"repositories": ["hello"], "permissions": {"contents": "read"}}"#;

pub(super) fn app_router() -> Router {
    app_of(demo())
}

/// The fake of `repos` with the App installed.
pub(super) fn app_of(repos: Repos) -> Router {
    let installation = installation("http://127.0.0.1:9/github/webhook");
    let clock = Arc::new(ManualClock::new(START));
    router_with_app(repos, None, Some(installation), clock)
}

/// A mint of `router` as the App with `body`: status and answer.
async fn mint(router: &Router, body: &str) -> (StatusCode, Value) {
    mint_on(router, 1, body).await
}

/// The same on the installation `id`.
pub(super) async fn mint_on(router: &Router, id: u64, body: &str) -> (StatusCode, Value) {
    let jwt = jwt(APP_ID, &APP_KEY.0, START);
    let path = format!("/app/installations/{id}/access_tokens");
    let (status, _, answer) = call(router, api("POST", &path, &jwt), body).await;
    (status, serde_json::from_str(&answer).unwrap_or(Value::Null))
}

/// `/_stand/tokens`, as JSON or as the page.
async fn page(router: &Router, json: bool) -> String {
    let mut request = axum::http::Request::get("/_stand/tokens");
    if json {
        request = request.header(header::ACCEPT, "application/json");
    }
    let (status, _, body) = call(router, request, "").await;
    assert_eq!(status, StatusCode::OK);
    body
}

/// The mint takes GitHub's `repositories` (names without owner) and
/// `permissions`, and answers them; a repository the installation does not
/// hold or a permission past its own is 422, a body not JSON 400, and none
/// of them makes a token.
#[tokio::test]
async fn a_mint_restricted_to_repositories_and_permissions_answers_its_scope() {
    let router = app_router();
    let (status, answer) = mint(&router, HELLO_READ).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    assert_eq!(answer["permissions"], json!({"contents": "read"}));
    assert_eq!(answer["repository_selection"], "selected");
    assert_eq!(
        answer["repositories"],
        json!([{"name": "hello", "full_name": "demo/hello"}])
    );
    assert!(answer["token"].as_str().unwrap().starts_with("ghs_"));

    let (status, answer) = mint(&router, "").await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(answer["repository_selection"], "all");
    assert!(answer.get("repositories").is_none());

    for refused in [
        r#"{"repositories": ["nope"]}"#,
        r#"{"repositories": ["hello", "nope"]}"#,
        r#"{"permissions": {"contents": "admin"}}"#,
        r#"{"permissions": {"administration": "read"}}"#,
        r#"{"permissions": {"contents": "everything"}}"#,
    ] {
        let (status, answer) = mint(&router, refused).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert!(answer["message"].is_string(), "{answer}");
    }
    assert_eq!(mint(&router, "{").await.0, StatusCode::BAD_REQUEST);
    let page: Value = serde_json::from_str(&page(&router, true).await).unwrap();
    assert_eq!(page["tokens"].as_array().unwrap().len(), 2, "{page:#}");
}

/// A scoped token reads its repositories; another repository is
/// 404 and a write 403, both recorded as refused; the page gives each token
/// its scope and the repositories it was served reads of, as JSON and HTML.
#[tokio::test]
async fn a_scoped_token_is_refused_past_its_scope_and_the_page_shows_it() {
    let router = app_router();
    let (_, answer) = mint(&router, HELLO_READ).await;
    let token = answer["token"].as_str().unwrap();
    let whole = installation_token(&router, START).await;
    let status = |method: &str, path: &str, token: &str| {
        let request = api(method, path, token);
        let router = router.clone();
        async move { call(&router, request, r#"{"body":"x"}"#).await.0 }
    };

    let hello = "/repos/demo/hello";
    assert_eq!(status("GET", hello, token).await, StatusCode::OK);
    let commit = "/repos/demo/hello/commits/main";
    assert_eq!(status("GET", commit, token).await, StatusCode::OK);
    let web = "/repos/demo/web";
    assert_eq!(status("GET", web, token).await, StatusCode::NOT_FOUND);
    let comments = "/repos/demo/hello/issues/1/comments";
    assert_eq!(status("POST", comments, token).await, StatusCode::FORBIDDEN);
    // the installation's own token is not scoped
    assert_eq!(status("GET", web, &whole).await, StatusCode::OK);

    let json: Value = serde_json::from_str(&page(&router, true).await).unwrap();
    let [scoped, unscoped] = json["tokens"].as_array().unwrap().as_slice() else {
        panic!("{json:#}")
    };
    assert_eq!(
        scoped["scope"],
        json!({"repositories": ["demo/hello"], "permissions": {"contents": "read"}})
    );
    assert_eq!(scoped["repos_read"], json!(["demo/hello"]));
    let lines = |list: &Value| -> Vec<(String, u64)> {
        let list = list.as_array().unwrap().iter();
        let line = |r: &Value| {
            (
                r["request"].as_str().unwrap().into(),
                r["status"].as_u64().unwrap(),
            )
        };
        list.map(line).collect()
    };
    assert_eq!(
        lines(&scoped["refused"]),
        vec![
            (format!("GET {web}"), 404),
            (format!("POST {comments}"), 403)
        ]
    );
    assert_eq!(scoped["reads"].as_array().unwrap().len(), 2);
    assert_eq!(scoped["writes"], json!([]));
    assert_eq!(unscoped["scope"], Value::Null);
    assert_eq!(unscoped["repos_read"], json!(["demo/web"]));

    let html = page(&router, false).await;
    let shown = "Scope: repositories demo/hello; permissions contents: read";
    assert!(html.contains(shown), "{html}");
    assert!(html.contains("Repositories read: demo/hello<"), "{html}");
    assert!(html.contains("Scope: the installation&#39;s"), "{html}");
    assert!(
        !html.contains(token) && !html.contains(&whole),
        "no token shown"
    );
}

/// Two owners serve a repository named `hello`, each of its own
/// installation: the App finds each's, and a mint of `hello` on one covers
/// that installation's alone, never the other's; a third installation is
/// 404.
#[tokio::test]
async fn a_mint_covers_only_the_repositories_of_the_installation_addressed() {
    let router = app_router();
    let second = format!("{SECOND_OWNER}/hello");
    let jwt = jwt(APP_ID, &APP_KEY.0, START);
    for (repo, id) in [("demo/hello", 1), (second.as_str(), 2)] {
        let path = format!("/repos/{repo}/installation");
        let (status, _, found) = call(&router, api("GET", &path, &jwt), "").await;
        assert_eq!(status, StatusCode::OK, "{found}");
        let found: Value = serde_json::from_str(&found).unwrap();
        assert_eq!(found["id"], id, "{found}");
        let owner = repo.split_once('/').unwrap().0;
        assert_eq!(found["account"]["login"], owner, "{found}");
        let tokens = format!("/app/installations/{id}/access_tokens");
        assert!(
            found["access_tokens_url"]
                .as_str()
                .unwrap()
                .ends_with(&tokens)
        );
    }
    let owned = |answer: &Value| answer["repositories"].clone();
    let (status, first) = mint_on(&router, 1, HELLO_READ).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    assert_eq!(
        owned(&first),
        json!([{"name": "hello", "full_name": "demo/hello"}])
    );
    let (status, other) = mint_on(&router, 2, HELLO_READ).await;
    assert_eq!(status, StatusCode::CREATED, "{other}");
    assert_eq!(
        owned(&other),
        json!([{"name": "hello", "full_name": second}])
    );
    let infra = r#"{"repositories": ["infra-gcp"]}"#;
    assert_eq!(
        mint_on(&router, 2, infra).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(mint_on(&router, 3, "").await.0, StatusCode::NOT_FOUND);

    // each reads its own hello, and is refused the other's
    let read = |token: &Value, repo: &str| {
        let request = api(
            "GET",
            &format!("/repos/{repo}"),
            token["token"].as_str().unwrap(),
        );
        let router = router.clone();
        async move { call(&router, request, "").await.0 }
    };
    assert_eq!(read(&first, "demo/hello").await, StatusCode::OK);
    assert_eq!(read(&first, &second).await, StatusCode::NOT_FOUND);
    assert_eq!(read(&other, &second).await, StatusCode::OK);
    assert_eq!(read(&other, "demo/hello").await, StatusCode::NOT_FOUND);
    let json: Value = serde_json::from_str(&page(&router, true).await).unwrap();
    let installations: Vec<&Value> = (json["tokens"].as_array().unwrap().iter())
        .map(|t| &t["installation"])
        .collect();
    assert_eq!(installations, [&json!(1), &json!(2)], "{json:#}");
}
