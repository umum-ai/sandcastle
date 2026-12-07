//! The App's JWT routes, its installation tokens, the guard of the API
//! routes and the page that records them.

use std::{sync::Arc, time::Duration};

use sandcastle_core::clock::ManualClock;

use super::*;

fn app_router(clock: Arc<ManualClock>) -> Router {
    let installation = installation("http://127.0.0.1:9/github/webhook");
    router_with_app(demo(), None, Some(installation), clock)
}

async fn send(router: &Router, method: &str, path: &str, auth: Option<&str>) -> StatusCode {
    let mut request = axum::http::Request::builder().method(method).uri(path);
    if let Some(auth) = auth {
        request = request.header(header::AUTHORIZATION, format!("Bearer {auth}"));
    }
    call(router, request, "").await.0
}

async fn page(router: &Router) -> serde_json::Value {
    let request =
        axum::http::Request::get("/_stand/tokens").header(header::ACCEPT, "application/json");
    let (status, _, body) = call(router, request, "").await;
    assert_eq!(status, StatusCode::OK);
    serde_json::from_str(&body).unwrap()
}

/// The JWT routes take only the App's JWT on the fake's clock: another key,
/// another id, an expired or a too long one, or none is refused 401.
#[tokio::test]
async fn the_apps_routes_take_only_its_jwt() {
    let router = app_router(Arc::new(ManualClock::new(START)));
    let (other, _) = crate::secrets::app_key_pair().unwrap();
    let lookup = "/repos/demo/hello/installation";
    let mint = "/app/installations/1/access_tokens";
    let ten_minutes_ago = START.saturating_sub(Duration::from_mins(10));
    for wrong in [
        jwt(APP_ID, &other, START),
        jwt("4243", &APP_KEY.0, START),
        jwt(APP_ID, &APP_KEY.0, ten_minutes_ago),
        jwt(APP_ID, &APP_KEY.0, START + Duration::from_mins(5)),
        USERS[0].1.to_owned(),
    ] {
        assert_eq!(
            send(&router, "GET", lookup, Some(&wrong)).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            send(&router, "POST", mint, Some(&wrong)).await,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        send(&router, "GET", lookup, None).await,
        StatusCode::UNAUTHORIZED
    );

    let jwt = jwt(APP_ID, &APP_KEY.0, START);
    let request = api("GET", lookup, &jwt);
    let (status, _, body) = call(&router, request, "").await;
    assert_eq!(status, StatusCode::OK);
    let found: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (found["id"].as_u64(), found["app_id"].as_u64()),
        (Some(1), Some(4242))
    );
    let missing = "/repos/demo/missing/installation";
    assert_eq!(
        send(&router, "GET", missing, Some(&jwt)).await,
        StatusCode::NOT_FOUND
    );
    let other_installation = "/app/installations/2/access_tokens";
    assert_eq!(
        send(&router, "POST", other_installation, Some(&jwt)).await,
        StatusCode::NOT_FOUND
    );
}

/// A token lives its lifetime: the API takes it until its `expires_at`,
/// then answers 401 and records the refusal under it; an unknown token is
/// refused too, a request without one is served and recorded as anonymous,
/// and a demo account's passes unrecorded.
#[tokio::test]
async fn a_token_is_taken_until_it_expires_and_every_request_is_recorded() {
    let clock = Arc::new(ManualClock::new(START));
    let router = app_router(clock.clone());
    let token = installation_token(&router, START).await;
    assert_eq!(
        send(&router, "GET", "/repos/demo/hello", Some(&token)).await,
        StatusCode::OK
    );
    assert_eq!(
        send(&router, "GET", "/repos/demo/hello", None).await,
        StatusCode::OK
    );
    let users = send(&router, "GET", "/repos/demo/hello", Some(USERS[0].1)).await;
    assert_eq!(users, StatusCode::OK);
    let unknown = send(&router, "GET", "/repos/demo/hello", Some("ghs_unknown")).await;
    assert_eq!(unknown, StatusCode::UNAUTHORIZED);
    clock.advance(TOKEN_LIFETIME.saturating_sub(Duration::from_secs(1)));
    let path = "/repos/demo/hello/issues/1/comments";
    let posted = call(&router, api("POST", path, &token), r#"{"body":"x"}"#)
        .await
        .0;
    assert_eq!(posted, StatusCode::CREATED);
    clock.advance(Duration::from_secs(1));
    let late = call(&router, api("POST", path, &token), r#"{"body":"y"}"#)
        .await
        .0;
    assert_eq!(late, StatusCode::UNAUTHORIZED);

    let page = page(&router).await;
    let [issued] = page["tokens"].as_array().unwrap().as_slice() else {
        panic!("{page:#}")
    };
    assert_eq!(issued["id"], 1);
    let at = |t: Duration| sandcastle_core::staging::rfc3339(t);
    assert_eq!(issued["issued_at"], at(START));
    assert_eq!(issued["expires_at"], at(START + TOKEN_LIFETIME));
    let requests = |list: &serde_json::Value| -> Vec<(String, u64)> {
        let list = list.as_array().unwrap().iter();
        list.map(|r| {
            (
                r["request"].as_str().unwrap().into(),
                r["status"].as_u64().unwrap(),
            )
        })
        .collect()
    };
    let one = |line: &str, status| vec![(line.to_owned(), status)];
    assert_eq!(
        requests(&issued["reads"]),
        one("GET /repos/demo/hello", 200)
    );
    assert_eq!(
        requests(&issued["writes"]),
        one(&format!("POST {path}"), 201)
    );
    assert_eq!(
        requests(&issued["refused"]),
        one(&format!("POST {path}"), 401)
    );
    assert_eq!(
        requests(&page["unknown"]),
        one("GET /repos/demo/hello", 401)
    );
    assert_eq!(
        requests(&page["anonymous"]),
        one("GET /repos/demo/hello", 200)
    );
    assert!(!page.to_string().contains(&token), "no token shown");
}
