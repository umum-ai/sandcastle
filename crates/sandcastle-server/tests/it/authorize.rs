//! The browser flow of PRD §11.2 on the real router and core, for
//! pre-registered clients: `/authorize` with PKCE, Sandcastle's consent page,
//! the GitHub App's user authorization (the GitHub double), the callback, and
//! the code redeemed at `/oauth/token` for an access token of `/mcp`.

use crate::common;

use axum::{body::Body, http::Request};
use common::{
    BASE, CONFIG, GITHUB_APP_SECRET, Harness, KEY, SETTINGS, browser::*, call_as, query_of, send,
};
use sandcastle_core::pkce::s256;
use serde_json::{Value, json};

#[tokio::test]
async fn the_metadata_names_the_authorization_endpoint_code_s256_the_three_grants_and_documents() {
    let h = Harness::new();
    let request = Request::get("/.well-known/oauth-authorization-server")
        .body(Body::empty())
        .unwrap();
    let (status, body) = send(h.router.clone(), request).await;
    assert_eq!(status, 200);
    let server: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        server["authorization_endpoint"],
        format!("{BASE}/authorize")
    );
    assert_eq!(server["response_types_supported"], json!(["code"]));
    assert_eq!(server["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(
        server["grant_types_supported"],
        json!([
            "authorization_code",
            "refresh_token",
            "urn:ietf:params:oauth:grant-type:token-exchange"
        ])
    );
    assert_eq!(
        server["token_endpoint_auth_methods_supported"],
        json!(["none"])
    );
    assert_eq!(server["client_id_metadata_document_supported"], true);
    assert!(server.get("registration_endpoint").is_none());
}

#[tokio::test]
async fn the_demo_client_gets_a_code_with_its_state_and_the_code_an_access_token_for_mcp() {
    let h = Harness::new();
    let mut b = Browser::new(&h.router);
    let page = consent(&mut b).await;
    // the client's name and its redirect URI's host, escaped
    assert!(
        page.body.contains("Demo &lt;client&gt; &amp; co"),
        "{}",
        page.body
    );
    assert!(page.body.contains("client.test"), "{}", page.body);
    let github = b.decide(&page, "approve").await.location.unwrap();
    let params = query_of(&github);
    assert!(
        github.starts_with("https://github.test/login/oauth/authorize?"),
        "{github}"
    );
    // Sandcastle's own PKCE, state and callback: nothing of the client's
    assert_eq!(params["redirect_uri"], format!("{BASE}/oauth/callback"));
    assert_ne!(params["state"], STATE);
    assert_ne!(params["code_challenge"], s256(VERIFIER));
    let back = h.github.approve(&github, "demo-agent");
    let params = b.get(&back).await.at_client();
    assert_eq!(params["state"], STATE);
    assert_eq!(params["app"], "1");

    let (status, body) = redeem(&h.router, &params["code"], &[]).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["token_type"], "Bearer");
    assert_eq!(body["expires_in"], 3600);
    let token = body["access_token"].as_str().unwrap();
    let claims: Value = jsonwebtoken::dangerous::insecure_decode_claims(token).unwrap();
    assert_eq!(
        (&claims["sub"], &claims["aud"]),
        (&json!("demo-agent"), &json!(BASE))
    );
    let listed = call_as(h.router.clone(), token, "list_stagings", json!({})).await;
    assert!(listed.is_ok(), "{listed:?}");
}

#[tokio::test]
async fn under_a_path_prefix_the_consent_form_posts_to_the_advertised_endpoint() {
    let h = Harness::new();
    let prefixed = h.settings_with(
        &SETTINGS.replace(
            "http://sandcastle.test:8080/",
            "https://example.com/sandcastle",
        ),
        KEY,
    );
    let request = Request::get("/.well-known/oauth-authorization-server")
        .body(Body::empty())
        .unwrap();
    let server: Value = serde_json::from_str(&send(prefixed.clone(), request).await.1).unwrap();
    let endpoint = server["authorization_endpoint"].as_str().unwrap();
    assert_eq!(endpoint, "https://example.com/sandcastle/authorize");
    let page = Browser::new(&prefixed)
        .get(&authorize(CLIENT, REDIRECT, &[], &[]))
        .await;
    assert_eq!(page.status, 200, "{page:?}");
    assert!(
        page.body
            .contains(&format!("<form method=\"post\" action=\"{endpoint}\">")),
        "{}",
        page.body
    );
}

#[tokio::test]
async fn a_request_with_a_resource_and_a_scope_goes_through_as_well() {
    let h = Harness::new();
    let mut b = Browser::new(&h.router);
    let resource = format!("{BASE}/mcp");
    // RFC 8707 allows several resource indicators; all are ignored
    let extra = [
        ("resource", resource.as_str()),
        ("resource", "https://elsewhere.test/api"),
        ("scope", "mcp openid"),
    ];
    let page = b.get(&authorize(CLIENT, REDIRECT, &extra, &[])).await;
    assert_eq!(page.status, 200, "{page:?}");
    let github = b.decide(&page, "approve").await.location.unwrap();
    let params = b
        .get(&h.github.approve(&github, "demo-agent"))
        .await
        .at_client();
    let (status, body) = redeem(
        &h.router,
        &params["code"],
        &[
            ("resource", &resource),
            ("resource", "https://elsewhere.test/api"),
            ("scope", "mcp"),
        ],
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let claims: Value =
        jsonwebtoken::dangerous::insecure_decode_claims(body["access_token"].as_str().unwrap())
            .unwrap();
    assert_eq!(claims["aud"], BASE);
}

#[tokio::test]
async fn an_unknown_client_or_redirect_uri_and_a_callback_without_a_pending_authorization_get_the_error_page()
 {
    let h = Harness::new();
    let mut b = Browser::new(&h.router);
    for client in [
        "nobody",
        "https://client.test/metadata.json",
        "http://localhost:9/metadata.json",
    ] {
        b.get(&authorize(client, REDIRECT, &[], &[]))
            .await
            .error_page();
    }
    for redirect in [
        "http://evil.test/callback",
        "http://client.test/callback",
        "http://client.test/callback?app=1&x",
    ] {
        b.get(&authorize(CLIENT, redirect, &[], &[]))
            .await
            .error_page();
    }
    // a repeated client or a missing redirect URI is refused the same way
    b.get(&format!(
        "{}&client_id={CLIENT}",
        authorize(CLIENT, REDIRECT, &[], &[])
    ))
    .await
    .error_page();
    b.get(&authorize(CLIENT, REDIRECT, &[], &["redirect_uri"]))
        .await
        .error_page();
    // the other client's redirect URI is not the demo client's
    b.get(&authorize(OTHER, OTHER_REDIRECT, &[], &[]))
        .await
        .error_page();
    for callback in [
        "/oauth/callback?code=x&state=nothing",
        "/oauth/callback",
        "/oauth/callback?error=access_denied&state=y",
    ] {
        b.get(callback).await.error_page();
    }
}

#[tokio::test]
async fn an_invalid_request_of_a_known_client_ends_at_its_redirect_uri_without_a_consent_page() {
    let h = Harness::new();
    let mut b = Browser::new(&h.router);
    let malformed = s256(VERIFIER).replace(|c: char| c.is_ascii_alphabetic(), "+");
    for (url, error) in [
        (
            authorize(CLIENT, REDIRECT, &[], &["code_challenge"]),
            "invalid_request",
        ),
        (
            authorize(CLIENT, REDIRECT, &[("code_challenge_method", "plain")], &[]),
            "invalid_request",
        ),
        (
            authorize(CLIENT, REDIRECT, &[], &["code_challenge_method"]),
            "invalid_request",
        ),
        (
            authorize(CLIENT, REDIRECT, &[("code_challenge", "short")], &[]),
            "invalid_request",
        ),
        (
            authorize(CLIENT, REDIRECT, &[("code_challenge", &malformed)], &[]),
            "invalid_request",
        ),
        (
            authorize(CLIENT, REDIRECT, &[("response_type", "token")], &[]),
            "unsupported_response_type",
        ),
        (
            authorize(CLIENT, REDIRECT, &[], &["response_type"]),
            "invalid_request",
        ),
    ] {
        let answer = b.get(&url).await;
        answer.error_at_client(error);
        assert!(
            answer.cookie.is_none() && !answer.body.contains("Approve"),
            "{url}"
        );
    }
    assert_eq!(*h.github.calls.lock().unwrap(), 0);
}

#[tokio::test]
async fn a_decline_a_refused_account_or_a_failure_upstream_ends_at_the_client_with_its_state_and_no_code()
 {
    let h = Harness::new();
    // declined on Sandcastle's consent page: GitHub is never asked
    let mut b = Browser::new(&h.router);
    let page = consent(&mut b).await;
    b.decide(&page, "decline")
        .await
        .error_at_client("access_denied");
    assert_eq!(*h.github.calls.lock().unwrap(), 0);
    // declined at GitHub
    let github = to_github(&mut b).await;
    b.get(&common::FakeGitHub::deny(&github))
        .await
        .error_at_client("access_denied");
    // an account outside allow
    let github = to_github(&mut b).await;
    b.get(&h.github.approve(&github, "outsider"))
        .await
        .error_at_client("access_denied");
    // a code GitHub never issued, with a valid state and cookie
    let github = to_github(&mut b).await;
    let state = &query_of(&github)["state"];
    let forged = format!("/oauth/callback?code=ghcode_never_issued&state={state}");
    b.get(&forged)
        .await
        .error_at_client("temporarily_unavailable");
    // GitHub not answering
    let github = to_github(&mut b).await;
    let back = h.github.approve(&github, "demo-agent");
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    b.get(&back)
        .await
        .error_at_client("temporarily_unavailable");
    let said = h.said().join("\n");
    assert!(said.contains("declined on the consent page"), "{said}");
    assert!(said.contains("bad_verification_code"), "{said}");
}

#[tokio::test]
async fn consent_and_callback_need_the_browsers_cookie_and_an_unused_pending_authorization() {
    let h = Harness::new();
    let mut b = Browser::new(&h.router);
    let page = consent(&mut b).await;
    let id = pending_id(&page);
    // another browser: no cookie, then a cookie of its own
    let mut other = Browser::new(&h.router);
    let approve = [("id", id.as_str()), ("decision", "approve")];
    other.post("/authorize", &approve).await.error_page();
    consent(&mut other).await;
    assert_ne!(other.cookie, b.cookie);
    other.post("/authorize", &approve).await.error_page();
    // still pending for its own browser, and used once
    let github = b.post("/authorize", &approve).await.location.unwrap();
    b.post("/authorize", &approve).await.error_page();
    b.post(
        "/authorize",
        &[("id", id.as_str()), ("decision", "decline")],
    )
    .await
    .error_page();
    // the callback: another browser is refused, its own is served once
    let back = h.github.approve(&github, "demo-agent");
    other.get(&back).await.error_page();
    let mut cookieless = Browser::new(&h.router);
    cookieless.get(&back).await.error_page();
    let params = b.get(&back).await.at_client();
    assert!(params.contains_key("code"));
    b.get(&back).await.error_page();
    // the pending id is no upstream state
    let page = consent(&mut b).await;
    b.get(&format!(
        "/oauth/callback?code=x&state={}",
        pending_id(&page)
    ))
    .await
    .error_page();
    // a pending authorization lives 10 minutes
    let page = consent(&mut b).await;
    h.advance(600);
    b.decide(&page, "approve").await.error_page();
}

#[tokio::test]
async fn the_cookie_is_http_only_and_lax_secure_only_on_https_and_the_pages_refuse_framing() {
    let h = Harness::new();
    let mut b = Browser::new(&h.router);
    let page = consent(&mut b).await;
    let cookie = page.cookie.clone().unwrap();
    let attributes: Vec<&str> = cookie.split("; ").collect();
    assert!(attributes[0].starts_with("sandcastle_browser="), "{cookie}");
    assert!(
        attributes.contains(&"HttpOnly") && attributes.contains(&"SameSite=Lax"),
        "{cookie}"
    );
    assert!(!attributes.contains(&"Secure"), "{cookie}");
    for answer in [
        &page,
        &b.get(&authorize("nobody", REDIRECT, &[], &[])).await,
    ] {
        assert_eq!(answer.headers["x-frame-options"], "DENY");
        assert!(answer.headers["content-security-policy"].contains("frame-ancestors 'none'"));
    }
    // the same browser keeps its cookie for a second authorization
    let again = consent(&mut b).await;
    assert_eq!(again.cookie.unwrap().split(';').next(), Some(attributes[0]));

    let https = h.settings_with(
        &SETTINGS.replace("http://sandcastle.test:8080/", "https://sandcastle.test/"),
        KEY,
    );
    let page = Browser::new(&https)
        .get(&authorize(CLIENT, REDIRECT, &[], &[]))
        .await;
    let cookie = page.cookie.unwrap();
    let attributes: Vec<&str> = cookie.split("; ").collect();
    assert!(
        attributes.contains(&"Secure") && attributes.contains(&"HttpOnly"),
        "{cookie}"
    );
    assert!(attributes.contains(&"SameSite=Lax"), "{cookie}");
}

#[tokio::test]
async fn a_code_is_refused_with_invalid_grant_for_a_wrong_verifier_client_redirect_uri_or_age() {
    let h = Harness::new();
    // a verifier RFC 7636 does not allow, though the client sent its challenge
    let short = "too-short";
    let mut b = Browser::new(&h.router);
    let challenge = s256(short);
    let page = b
        .get(&authorize(
            CLIENT,
            REDIRECT,
            &[("code_challenge", &challenge)],
            &[],
        ))
        .await;
    let github = b.decide(&page, "approve").await.location.unwrap();
    let malformed = b
        .get(&h.github.approve(&github, "demo-agent"))
        .await
        .at_client()["code"]
        .clone();
    let refused = [
        (
            fresh_code(&h).await,
            vec![(
                "code_verifier",
                "the-wrong-verifier-of-the-demo-client-0123456789",
            )],
        ),
        (malformed, vec![("code_verifier", short)]),
        (fresh_code(&h).await, vec![("client_id", OTHER)]),
        (fresh_code(&h).await, vec![("redirect_uri", OTHER_REDIRECT)]),
        ("never-issued".into(), vec![]),
    ];
    for (code, changed) in refused {
        let (status, body) = redeem(&h.router, &code, &changed).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (400, Some("invalid_grant")),
            "{changed:?}: {body}"
        );
        assert!(body.get("access_token").is_none());
    }
    // a code lives 5 minutes
    let code = fresh_code(&h).await;
    h.advance(300);
    let (status, body) = redeem(&h.router, &code, &[]).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (400, Some("invalid_grant")),
        "{body}"
    );
    // a code's 5 minutes start at its issue, not before GitHub answered
    let mut b = Browser::new(&h.router);
    let github = to_github(&mut b).await;
    let back = h.github.approve(&github, "demo-agent");
    let release = h.gates.hold("exchange_code", "");
    let (answer, ()) = tokio::join!(b.get(&back), async {
        h.gates.entered.notified().await;
        h.advance(60);
        release.send(()).unwrap();
    });
    let code = answer.at_client()["code"].clone();
    h.advance(299);
    let (status, body) = redeem(&h.router, &code, &[]).await;
    assert_eq!(status, 200, "{body}");
    // a malformed request is invalid_request
    let code = fresh_code(&h).await;
    for missing in ["code", "client_id", "redirect_uri", "code_verifier"] {
        let (status, body) = redeem(&h.router, &code, &[(missing, "")]).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (400, Some("invalid_request")),
            "{missing}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_code_gives_one_token_replayed_or_presented_at_once() {
    let h = Harness::new();
    let code = fresh_code(&h).await;
    let (status, _) = redeem(&h.router, &code, &[]).await;
    assert_eq!(status, 200);
    let (status, body) = redeem(&h.router, &code, &[]).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (400, Some("invalid_grant"))
    );

    let code = fresh_code(&h).await;
    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let (router, code) = (h.router.clone(), code.clone());
            tokio::spawn(async move { redeem(&router, &code, &[]).await.0 })
        })
        .collect();
    let mut statuses = Vec::new();
    for task in tasks {
        statuses.push(task.await.unwrap());
    }
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 400, 400, 400, 400, 400, 400, 400]);
}

#[tokio::test]
async fn an_account_out_of_allow_loses_its_token_of_the_flow_and_gets_no_new_one() {
    let h = Harness::new();
    let code = fresh_code(&h).await;
    let (_, body) = redeem(&h.router, &code, &[]).await;
    let token = body["access_token"].as_str().unwrap().to_owned();
    assert_eq!(mcp_status(&h.router, &token).await, 200);
    let removed = CONFIG.replace("allow: [demo-agent, second-agent]", "allow: [second-agent]");
    let removed = h.router_with(&removed, KEY);
    assert_eq!(mcp_status(&removed, &token).await, 401);
    // a new authorization of the account ends without a code
    let mut b = Browser::new(&removed);
    let github = to_github(&mut b).await;
    b.get(&h.github.approve(&github, "demo-agent"))
        .await
        .error_at_client("access_denied");
    // while another allowed account still gets one
    let mut b = Browser::new(&removed);
    let params = {
        let github = to_github(&mut b).await;
        let back = h.github.approve(&github, "second-agent");
        b.get(&back).await.at_client()
    };
    assert_eq!(redeem(&removed, &params["code"], &[]).await.0, 200);
}

#[tokio::test]
async fn no_github_code_user_token_or_client_secret_is_answered_said_or_stored() {
    let h = Harness::new();
    let mut seen = Vec::new();
    for login in ["demo-agent", "outsider"] {
        let mut b = Browser::new(&h.router);
        let params = flow(&h, &mut b, login).await;
        if let Some(code) = params.get("code") {
            let (_, body) = redeem(&h.router, code, &[]).await;
            seen.push(body.to_string());
            let token = body["access_token"].as_str().unwrap();
            let created = call_as(
                h.router.clone(),
                token,
                "create_staging",
                json!({"name": "demo"}),
            )
            .await;
            seen.push(format!("{created:?}"));
        }
        seen.extend(b.seen);
    }
    let mut b = Browser::new(&h.router);
    let github = to_github(&mut b).await;
    let back = h.github.approve(&github, "demo-agent");
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    b.get(&back).await;
    seen.extend(b.seen);
    seen.extend(h.said());
    for (key, record) in h.store.dump() {
        seen.push(key);
        seen.push(String::from_utf8_lossy(&record.value).into_owned());
    }
    let issued = h.github.issued.lock().unwrap().clone();
    assert!(issued.iter().any(|i| i.starts_with("ghu_")), "{issued:?}");
    for secret in issued.iter().map(String::as_str).chain([GITHUB_APP_SECRET]) {
        assert!(!seen.iter().any(|s| s.contains(secret)), "{secret}");
    }
}

/// The CLI's built-in client: known with nothing in the config, on its
/// loopback callback at any port (RFC 8252 §7.3), named on the consent page;
/// its code is bound to the exact redirect URI it was given.
#[tokio::test]
async fn the_clis_client_id_takes_its_loopback_callback_on_any_port_without_config() {
    use sandcastle_server::CLI_CLIENT_ID;
    let h = Harness::new();
    assert!(!h.settings.clients.iter().any(|c| c.id == CLI_CLIENT_ID));
    for redirect in [
        "http://127.0.0.1:49152/callback",
        "http://127.0.0.1:8/callback",
        "http://[::1]:65535/callback",
    ] {
        let page = Browser::new(&h.router)
            .get(&authorize(CLI_CLIENT_ID, redirect, &[], &[]))
            .await;
        assert_eq!(page.status, 200, "{redirect}: {page:?}");
        assert!(
            page.body.contains("<strong>Sandcastle CLI</strong>"),
            "{}",
            page.body
        );
    }
    let redirect = "http://127.0.0.1:50123/callback";
    let mut b = Browser::new(&h.router);
    let page = b.get(&authorize(CLI_CLIENT_ID, redirect, &[], &[])).await;
    let github = b.decide(&page, "approve").await.location.unwrap();
    let back = b.get(&h.github.approve(&github, "demo-agent")).await;
    let location = back.location.unwrap();
    assert!(
        location.starts_with(&format!("{redirect}?code=")),
        "{location}"
    );
    let code = query_of(&location)["code"].clone();
    let fields = |redirect_uri| {
        vec![
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("client_id", CLI_CLIENT_ID),
            ("redirect_uri", redirect_uri),
            ("code_verifier", VERIFIER),
        ]
    };
    // another port at the redeem is another redirect URI: the code is used up
    let (status, body) = post_token(&h.router, &fields("http://127.0.0.1:50124/callback")).await;
    assert_eq!((status, &body["error"]), (400, &json!("invalid_grant")));
    let mut b = Browser::new(&h.router);
    let page = b.get(&authorize(CLI_CLIENT_ID, redirect, &[], &[])).await;
    let github = b.decide(&page, "approve").await.location.unwrap();
    let back = b.get(&h.github.approve(&github, "demo-agent")).await;
    let code = query_of(&back.location.unwrap())["code"].clone();
    let fields = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("client_id", CLI_CLIENT_ID),
        ("redirect_uri", redirect),
        ("code_verifier", VERIFIER),
    ];
    let (status, body) = post_token(&h.router, &fields).await;
    assert_eq!(status, 200, "{body}");
    assert!(body["refresh_token"].is_string());
}

#[tokio::test]
async fn the_clis_client_id_is_refused_any_other_redirect_with_the_error_page() {
    use sandcastle_server::CLI_CLIENT_ID;
    let h = Harness::new();
    for redirect in [
        "http://127.0.0.1:49152/other",
        "http://127.0.0.1:49152/callback?x=1",
        "http://127.0.0.1:49152/callback#x",
        "http://127.0.0.1/callback",
        "http://localhost:49152/callback",
        "http://client.test:49152/callback",
        "https://127.0.0.1:49152/callback",
        "http://10.0.0.1:49152/callback",
    ] {
        let page = Browser::new(&h.router)
            .get(&authorize(CLI_CLIENT_ID, redirect, &[], &[]))
            .await;
        page.error_page();
        assert!(page.body.contains("loopback callback"), "{}", page.body);
    }
}
