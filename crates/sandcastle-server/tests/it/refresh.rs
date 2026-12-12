//! The browser flow issues a rotating refresh token with each redeemed code.
//! A refresh consumes it and issues a new pair. Each token is bound to its
//! client, lives 30 days on the injected clock and is stored only as a hash.

use crate::{auth, common};

use axum::Router;
use common::{APPROVER, CONFIG, Fetched, GITHUB_USERS, Harness, KEY, browser::*, send};
use sandcastle_core::clock::Clock;
use serde_json::{Value, json};

const DAY: u64 = 24 * 3600;
/// A document client, on another host than its redirect URI.
const DOC: &str = "https://docs.example/oauth/app.json";

/// The access and refresh token of a fresh flow of the demo client for
/// demo-agent.
async fn pair(h: &Harness) -> (String, String) {
    let code = fresh_code(h).await;
    let (status, body) = redeem(&h.router, &code, &[]).await;
    assert_eq!(status, 200, "{body}");
    tokens(&body)
}

fn tokens(body: &Value) -> (String, String) {
    let token = |name: &str| {
        body[name]
            .as_str()
            .unwrap_or_else(|| panic!("{name}: {body}"))
    };
    (token("access_token").into(), token("refresh_token").into())
}

/// `grant_type=refresh_token` of `token` by `client`.
async fn refresh(router: &Router, token: &str, client: &str) -> (u16, Value) {
    let fields = [
        ("grant_type", "refresh_token"),
        ("refresh_token", token),
        ("client_id", client),
    ];
    post_token(router, &fields).await
}

/// Asserts the refresh's new pair, and gives it.
async fn refreshed(router: &Router, token: &str, client: &str) -> (String, String) {
    let (status, body) = refresh(router, token, client).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        (&body["token_type"], &body["expires_in"]),
        (&json!("Bearer"), &json!(3600))
    );
    tokens(&body)
}

async fn assert_refused(router: &Router, token: &str, client: &str) {
    let (status, body) = refresh(router, token, client).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (400, Some("invalid_grant")),
        "{body}"
    );
    assert!(body.get("access_token").is_none(), "{body}");
}

async fn config_status(router: &Router, token: &str) -> u16 {
    let request = axum::http::Request::get("/v1/config")
        .header("authorization", format!("Bearer {token}"))
        .body(axum::body::Body::empty())
        .unwrap();
    send(router.clone(), request).await.0
}

#[tokio::test]
async fn an_approver_removed_from_allow_can_still_sign_in_and_refresh_until_both_roles_are_gone() {
    let h = Harness::fresh(CONFIG);
    let github = GITHUB_USERS[1].0;
    let first = auth::exchanged(&h.router, github).await;
    assert_eq!(config_status(&h.router, &first).await, 200);
    h.reconfigure(CONFIG);
    assert_eq!(mcp_status(&h.router, &first).await, 200);
    let code = flow(&h, &mut Browser::new(&h.router), APPROVER).await;

    h.reconfigure(&CONFIG.replace("demo-agent, second-agent", "demo-agent"));
    let (status, pair) = redeem(&h.router, &code["code"], &[]).await;
    assert_eq!(status, 200, "{pair}");
    let (access, refresh) = tokens(&pair);
    let (rotated, next) = refreshed(&h.router, &refresh, CLIENT).await;
    let exchanged = auth::exchanged(&h.router, github).await;
    let again = flow(&h, &mut Browser::new(&h.router), APPROVER).await;
    assert_eq!(redeem(&h.router, &again["code"], &[]).await.0, 200);
    for token in [&first, &access, &rotated, &exchanged] {
        assert_eq!(config_status(&h.router, token).await, 200);
        assert_eq!(mcp_status(&h.router, token).await, 401);
    }

    // Same signing key and Store, but the operator appointed someone else.
    let ops = h.new_ops().with_approvers(vec!["demo-agent".into()]);
    let removed = sandcastle_server::router(std::sync::Arc::new(ops), KEY, None, None);
    assert_eq!(config_status(&removed, &rotated).await, 401);
    assert_eq!(auth::exchange_at(&removed, github).await.0, 400);
    assert_refused(&removed, &next, CLIENT).await;
    let mut browser = Browser::new(&removed);
    let url = to_github(&mut browser).await;
    browser
        .get(&h.github.approve(&url, APPROVER))
        .await
        .error_at_client("access_denied");
}

#[tokio::test]
async fn a_refresh_gives_a_new_pair_and_uses_the_presented_token_up() {
    let h = Harness::new();
    let (access, token) = pair(&h).await;
    // the clock stays put: both tokens still change
    let (new_access, new_token) = refreshed(&h.router, &token, CLIENT).await;
    assert_ne!(new_token, token);
    assert_ne!(new_access, access);
    assert_eq!(mcp_status(&h.router, &new_access).await, 200);
    assert_refused(&h.router, &token, CLIENT).await;
    // the new one is good once in turn
    refreshed(&h.router, &new_token, CLIENT).await;
    assert_refused(&h.router, &new_token, CLIENT).await;
    // a malformed request is invalid_request
    for missing in ["refresh_token", "client_id"] {
        let mut fields = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", "x"),
            ("client_id", CLIENT),
        ];
        fields.retain(|(n, _)| *n != missing);
        let (status, body) = post_token(&h.router, &fields).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (400, Some("invalid_request")),
            "{missing}"
        );
    }
}

#[tokio::test]
async fn after_its_access_token_expired_a_refresh_gives_one_of_an_hour_from_the_refresh() {
    let h = Harness::new();
    let (access, token) = pair(&h).await;
    h.advance(3600 + 120);
    assert_eq!(mcp_status(&h.router, &access).await, 401);
    let (access, _) = refreshed(&h.router, &token, CLIENT).await;
    assert_eq!(mcp_status(&h.router, &access).await, 200);
    let claims: Value = jsonwebtoken::dangerous::insecure_decode_claims(&access).unwrap();
    assert_eq!(claims["exp"], h.clock.now().as_secs() + 3600);
    assert_eq!(claims["sub"], "demo-agent");
}

/// Two presentations read the token's record before either uses it up:
/// the conditional delete lets one win.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_two_presentations_at_once_exactly_one_gets_a_pair() {
    let h = Harness::new();
    let (_, token) = pair(&h).await;
    let release = h.store.hold_delete(|key| key.starts_with("refresh/"));
    let first = tokio::spawn({
        let (router, token) = (h.router.clone(), token.clone());
        async move { refresh(&router, &token, CLIENT).await }
    });
    h.store.entered.notified().await;
    let (second, _) = refresh(&h.router, &token, CLIENT).await;
    release.send(()).unwrap();
    let (first, body) = first.await.unwrap();
    let mut statuses = [first, second];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 400], "{body}");

    // and many at once
    let (_, token) = pair(&h).await;
    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let (router, token) = (h.router.clone(), token.clone());
            tokio::spawn(async move { refresh(&router, &token, CLIENT).await.0 })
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
async fn an_unknown_token_another_clients_or_an_account_out_of_allow_gets_invalid_grant() {
    let h = Harness::new();
    let doc = json!({
        "client_id": DOC,
        "redirect_uris": [REDIRECT],
        "token_endpoint_auth_method": "none",
    });
    h.documents
        .serve(DOC, Fetched::Body(doc.to_string().into_bytes()));
    assert_refused(&h.router, "never-issued", CLIENT).await;
    let (_, demo) = pair(&h).await;
    let mut b = Browser::new(&h.router);
    let page = b.get(&authorize(DOC, REDIRECT, &[], &[])).await;
    let github = b.decide(&page, "approve").await.location.unwrap();
    let code = b
        .get(&h.github.approve(&github, "demo-agent"))
        .await
        .at_client()["code"]
        .clone();
    let (_, body) = redeem(&h.router, &code, &[("client_id", DOC)]).await;
    let (_, document) = tokens(&body);
    // another client's, both ways; a refusal uses nothing up
    assert_refused(&h.router, &demo, DOC).await;
    assert_refused(&h.router, &demo, OTHER).await;
    assert_refused(&h.router, &document, CLIENT).await;
    let removed = h.router_with(
        &CONFIG.replace("allow: [demo-agent, second-agent]", "allow: [second-agent]"),
        KEY,
    );
    assert_refused(&removed, &demo, CLIENT).await;
    assert_refused(&removed, &document, DOC).await;
    // back in allow, both are good
    h.reconfigure(CONFIG);
    refreshed(&h.router, &demo, CLIENT).await;
    let (access, _) = refreshed(&h.router, &document, DOC).await;
    assert_eq!(mcp_status(&h.router, &access).await, 200);
}

/// A Store that fails the new record's write, or the use of the presented
/// one, answers `temporarily_unavailable` and leaves the presented token
/// good, and no other.
#[tokio::test]
async fn a_store_failing_a_refresh_leaves_the_presented_token_good() {
    let h = Harness::new();
    let (_, token) = pair(&h).await;
    let before = h.store.records();
    // dropping the sender fails the gated write at once
    drop(h.store.hold(|key, _| key.starts_with("refresh/")));
    let (status, body) = refresh(&h.router, &token, CLIENT).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (503, Some("temporarily_unavailable"))
    );
    drop(h.store.hold_delete(|key| key.starts_with("refresh/")));
    let (status, body) = refresh(&h.router, &token, CLIENT).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (503, Some("temporarily_unavailable"))
    );
    assert_eq!(
        h.store.records().keys().collect::<Vec<_>>(),
        before.keys().collect::<Vec<_>>()
    );
    refreshed(&h.router, &token, CLIENT).await;
}

#[tokio::test]
async fn a_token_lives_30_days_from_its_own_issue() {
    let h = Harness::new();
    let (_, first) = pair(&h).await;
    let (_, second) = pair(&h).await;
    h.advance(30 * DAY - 1);
    let (_, renewed) = refreshed(&h.router, &first, CLIENT).await;
    h.advance(1);
    assert_refused(&h.router, &second, CLIENT).await;
    // the token of the refresh lives on past its predecessor's deadline
    let (_, renewed) = refreshed(&h.router, &renewed, CLIENT).await;
    h.advance(30 * DAY - 1);
    refreshed(&h.router, &renewed, CLIENT).await;
}

#[tokio::test]
async fn a_token_survives_a_restart_of_serve() {
    let mut h = Harness::new();
    let (_, token) = pair(&h).await;
    h.restart();
    let (access, _) = refreshed(&h.router, &token, CLIENT).await;
    assert_eq!(mcp_status(&h.router, &access).await, 200);
}

/// The Store keeps a hash of each token: no key or record holds a token,
/// and nothing said holds a token, a code or a GitHub code or token.
#[tokio::test]
async fn neither_the_store_nor_the_log_holds_a_token_or_a_code() {
    let h = Harness::new();
    let code = fresh_code(&h).await;
    let (_, body) = redeem(&h.router, &code, &[]).await;
    let (_, first) = tokens(&body);
    let (_, second) = refreshed(&h.router, &first, CLIENT).await;
    assert_refused(&h.router, &first, CLIENT).await;
    let records = h.store.dump();
    assert!(
        records.keys().any(|k| k.starts_with("refresh/")),
        "{records:?}"
    );
    let mut kept: Vec<String> = h.said();
    for (key, record) in records {
        kept.push(key);
        kept.push(String::from_utf8_lossy(&record.value).into_owned());
    }
    let issued = h.github.issued.lock().unwrap().clone();
    assert_ne!(issued, [] as [String; 0]);
    for secret in [&first, &second, &code].into_iter().chain(&issued) {
        assert!(
            !kept.iter().any(|k| k.contains(secret.as_str())),
            "{secret} in {kept:?}"
        );
    }
    assert!(
        h.said()
            .iter()
            .any(|l| l.contains("refresh of client demo-client")),
        "{:?}",
        h.said()
    );
}
