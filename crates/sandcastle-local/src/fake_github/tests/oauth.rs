//! The user authorization, `/user` and the clients' documents.

use std::collections::HashMap;

use serde_json::json;

use super::*;

#[tokio::test]
async fn user_names_the_demo_account_of_a_token_and_refuses_any_other() {
    let user = |auth: Option<String>| async move {
        let mut request = axum::http::Request::get("/user");
        if let Some(auth) = auth {
            request = request.header(header::AUTHORIZATION, auth);
        }
        let response = router(demo())
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        )
    };
    for (login, token) in USERS {
        for scheme in ["Bearer", "token"] {
            let (status, body) = user(Some(format!("{scheme} {token}"))).await;
            assert_eq!(
                (status, body["login"].as_str()),
                (StatusCode::OK, Some(login))
            );
        }
    }
    for auth in [
        Some("Bearer gho_unknown".into()),
        Some(USERS[0].1.into()),
        None,
    ] {
        let (status, body) = user(auth.clone()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{auth:?}");
        assert_eq!(body["message"], "Bad credentials");
    }
}

#[tokio::test]
async fn serves_the_demo_clients_document_and_each_wrong_one_at_the_host_it_is_reached_at() {
    let fetch = |path: &str| {
        let request = axum::http::Request::get(path)
            .header(header::HOST, "gh.test:81")
            .body(Body::empty())
            .unwrap();
        async move {
            let response = router(demo()).oneshot(request).await.unwrap();
            let status = response.status();
            let body = response.into_body().collect().await.unwrap().to_bytes();
            (status, body.to_vec())
        }
    };
    let doc = |body: &[u8]| serde_json::from_slice::<serde_json::Value>(body).unwrap();
    let (status, body) = fetch(DEMO_DOCUMENT).await;
    assert_eq!(status, StatusCode::OK);
    let demo = json!({
        "client_id": "http://gh.test:81/clients/demo.json",
        "client_name": DEMO_DOCUMENT_NAME,
        "redirect_uris": ["http://gh.test:81/demo/callback"],
        "token_endpoint_auth_method": "none",
    });
    assert_eq!(doc(&body), demo);
    let mut served = Vec::new();
    for (path, _) in WRONG_DOCUMENTS {
        let (status, body) = fetch(path).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        served.push(body);
    }
    let [wrong_id, unlisted, not_json, large, secret, auth] = &served[..] else {
        unreachable!()
    };
    let with = |field: &str, value: serde_json::Value, url: &str| {
        let mut d = demo.clone();
        d["client_id"] = json!(format!("http://gh.test:81{url}"));
        d[field] = value;
        d
    };
    assert_eq!(
        doc(wrong_id),
        with(
            "client_id",
            json!("http://gh.test:81/clients/demo.json"),
            ""
        )
    );
    assert_eq!(
        doc(unlisted),
        with(
            "redirect_uris",
            json!(["http://gh.test:81/elsewhere/callback"]),
            WRONG_DOCUMENTS[1].0
        )
    );
    assert!(serde_json::from_slice::<serde_json::Value>(not_json).is_err());
    assert!(large.len() > 64 * 1024, "{}", large.len());
    let mut large = doc(large);
    large.as_object_mut().unwrap().remove("padding").unwrap();
    assert_eq!(
        large,
        with(
            "client_name",
            json!(DEMO_DOCUMENT_NAME),
            WRONG_DOCUMENTS[3].0
        )
    );
    let mut secret = doc(secret);
    assert_eq!(secret["token_endpoint_auth_method"], "none");
    assert!(
        secret
            .as_object_mut()
            .unwrap()
            .remove("client_secret")
            .is_some()
    );
    assert_eq!(
        secret,
        with(
            "client_name",
            json!(DEMO_DOCUMENT_NAME),
            WRONG_DOCUMENTS[4].0
        )
    );
    assert_eq!(
        doc(auth),
        with(
            "token_endpoint_auth_method",
            json!("client_secret_basic"),
            WRONG_DOCUMENTS[5].0
        )
    );
    assert_eq!(fetch("/clients/none.json").await.0, StatusCode::NOT_FOUND);
}

fn query(url: &str) -> HashMap<String, String> {
    reqwest::Url::parse(url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

#[tokio::test]
async fn the_user_authorization_page_signs_a_demo_account_in_or_cancels_back_to_the_redirect_uri() {
    let app = with_app();
    let challenge = sandcastle_core::pkce::s256("v".repeat(43).as_str());
    let params = format!(
        "client_id=Iv23.x&redirect_uri=http%3A%2F%2Fc.test%2Fcb%3Fx%3D1&state=%3Ca%22b%3E&code_challenge={challenge}"
    );
    let get =
        |extra: &str| axum::http::Request::get(format!("/login/oauth/authorize?{params}{extra}"));
    let (status, _, page) = call(&app, get("&code_challenge_method=S256"), "").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    for shown in [
        "demo-agent",
        "demo-outsider",
        "demo-approver",
        "Cancel",
        "value=\"&lt;a&quot;b&gt;\"",
    ] {
        assert!(page.contains(shown), "{shown} in {page}");
    }
    assert!(!page.contains("<a\"b>"), "{page}");
    assert_eq!(
        call(&app, get("&code_challenge_method=plain"), "").await.0,
        StatusCode::BAD_REQUEST
    );
    let other = axum::http::Request::get(
        "/login/oauth/authorize?client_id=Iv23.other&redirect_uri=http%3A%2F%2Fc.test%2F",
    );
    assert_eq!(call(&app, other, "").await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        call(&router(demo()), get("&code_challenge_method=S256"), "")
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    // signed in: back with a code and the state, to the redirect_uri as given
    let (status, location, _) = call(
        &app,
        post("/login/oauth/authorize"),
        &format!("{params}&login=demo-outsider"),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    assert!(
        location.starts_with("http://c.test/cb?x=1&code=fakecode_"),
        "{location}"
    );
    let back = query(&location);
    assert_eq!(back["state"], "<a\"b>");
    // cancelled: access_denied and the state, no code
    let (status, location, _) = call(
        &app,
        post("/login/oauth/authorize"),
        &format!("{params}&cancel=1"),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    let denied = query(&location);
    assert_eq!(
        (denied["error"].as_str(), denied["state"].as_str()),
        ("access_denied", "<a\"b>")
    );
    assert!(!denied.contains_key("code"));

    redeems_the_code_once(&app, &back["code"]).await;
}

/// The code redeemed form-encoded as GitHub answers without `Accept: JSON`, then refused once redeemed.
async fn redeems_the_code_once(app: &Router, code: &str) {
    let redeem = |secret: &str| {
        format!(
            "client_id=Iv23.x&client_secret={secret}&code={}&redirect_uri=http%3A%2F%2Fc.test%2Fcb%3Fx%3D1&code_verifier={}",
            code,
            "v".repeat(43)
        )
    };
    let (status, _, refused) = call(app, post("/login/oauth/access_token"), &redeem("wrong")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        refused.starts_with("error=incorrect_client_credentials&"),
        "{refused}"
    );
    let (status, _, answer) = call(
        app,
        post("/login/oauth/access_token"),
        &redeem("the-secret"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token = answer
        .strip_prefix("access_token=")
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    assert!(
        token.starts_with("ghu_") && answer.ends_with("&token_type=bearer&scope="),
        "{answer}"
    );
    let user =
        axum::http::Request::get("/user").header(header::AUTHORIZATION, format!("Bearer {token}"));
    let (status, _, user) = call(app, user, "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(user.contains("\"login\":\"demo-outsider\""), "{user}");
    // redeemed once
    let (_, _, again) = call(
        app,
        post("/login/oauth/access_token").header(header::ACCEPT, "application/json"),
        &redeem("the-secret"),
    )
    .await;
    assert!(
        again.contains("\"error\":\"bad_verification_code\""),
        "{again}"
    );
}

#[tokio::test]
async fn the_demo_page_shows_the_code_and_state_or_the_error_and_its_description_escaped() {
    let app = router(demo());
    let get = |query: &str| axum::http::Request::get(format!("/demo/callback?{query}"));
    let (status, _, page) = call(&app, get("code=fakecode_1%3Cb%3E&state=s%26t"), "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        page.contains("fakecode_1&lt;b&gt;") && page.contains("s&amp;t"),
        "{page}"
    );
    assert!(!page.contains("error"), "{page}");
    let (_, _, page) = call(
        &app,
        get("error=access_denied&error_description=%3Cscript%3Ex&state=st"),
        "",
    )
    .await;
    assert!(
        page.contains("access_denied") && page.contains("&lt;script&gt;x") && page.contains("st"),
        "{page}"
    );
    assert!(
        !page.contains("<script>") && !page.contains("code:"),
        "{page}"
    );
}
