//! Installation tokens scoped by the mint's `repositories` and
//! `permissions`: what the mint takes and answers, what the guard refuses
//! past a scope, and how `/_stand/tokens` shows it.

use std::sync::Arc;

use sandcastle_core::clock::ManualClock;
use serde_json::{Value, json};

use super::*;

const HELLO_READ: &str = r#"{"repositories": ["hello"], "permissions": {"contents": "read"}}"#;

fn app_router() -> Router {
    let installation = installation("http://127.0.0.1:9/github/webhook");
    let clock = Arc::new(ManualClock::new(START));
    router_with_app(demo(), None, Some(installation), clock)
}

/// A mint of `router` as the App with `body`: status and answer.
async fn mint(router: &Router, body: &str) -> (StatusCode, Value) {
    let jwt = jwt(APP_ID, &APP_KEY.0, START);
    let request = api("POST", "/app/installations/1/access_tokens", &jwt);
    let (status, _, answer) = call(router, request, body).await;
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
        r#"{"permissions": {"contents": "write"}}"#,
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
