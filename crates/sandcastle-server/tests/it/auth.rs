//! Sandcastle's own access tokens on the real router and core: the RFC 8693
//! exchange of a GitHub token at `/oauth/token`, the bearer check of `/mcp`
//! with its challenge, the discovery documents, expiry on the moved clock,
//! `allow` checked on every call, and the key kept in the data directory.

use crate::common;

use axum::{Router, body::Body, http::Request};
use common::{BASE, CONFIG, GITHUB_USERS, Harness, KEY, block, call_as, mcp, send, token_for};
use http_body_util::BodyExt;
use sandcastle_core::staging::Status;
use serde_json::{Value, json};
use tower::ServiceExt;

const AGENT: &str = GITHUB_USERS[0].0;
const SECOND: &str = GITHUB_USERS[1].0;
const OUTSIDER: &str = GITHUB_USERS[2].0;
const UNKNOWN: &str = "gho_nobody_knows_this_one";
const EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const ACCESS: &str = "urn:ietf:params:oauth:token-type:access_token";
const CHALLENGE: &str = r#"Bearer resource_metadata="http://sandcastle.test:8080/.well-known/oauth-protected-resource""#;

/// `POST /oauth/token` with the form `fields`: the status and the body.
async fn post_token(router: &Router, fields: &[(&str, &str)]) -> (u16, String) {
    let form: Vec<String> = fields
        .iter()
        .map(|(k, v)| format!("{k}={}", v.replace(':', "%3A")))
        .collect();
    let request = Request::post("/oauth/token")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(form.join("&")))
        .unwrap();
    send(router.clone(), request).await
}

pub async fn exchange_at(router: &Router, github_token: &str) -> (u16, String) {
    let fields = [
        ("grant_type", EXCHANGE),
        ("subject_token", github_token),
        ("subject_token_type", ACCESS),
    ];
    post_token(router, &fields).await
}

/// The access token an exchange of `github_token` on `router` gives.
pub async fn exchanged(router: &Router, github_token: &str) -> String {
    let (status, body) = exchange_at(router, github_token).await;
    assert_eq!(status, 200, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    body["access_token"].as_str().unwrap().to_owned()
}

/// The status and `WWW-Authenticate` of a `tools/list` with `token`.
async fn list(router: &Router, token: Option<&str>) -> (u16, Option<String>) {
    let response = router
        .clone()
        .oneshot(mcp(token, "tools/list", json!({})))
        .await
        .unwrap();
    let challenge = response.headers().get("www-authenticate");
    let challenge = challenge.map(|v| v.to_str().unwrap().to_owned());
    (response.status().as_u16(), challenge)
}

async fn get_json(router: &Router, path: &str) -> (u16, Value) {
    let request = Request::get(path).body(Body::empty()).unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn a_missing_or_garbage_token_gets_the_challenge_and_discovery_needs_no_bearer() {
    let h = Harness::new();
    for token in [None, Some(""), Some("garbage"), Some("a.b.c")] {
        assert_eq!(
            list(&h.router, token).await,
            (401, Some(CHALLENGE.into())),
            "{token:?}"
        );
    }
    let (status, resource) = get_json(&h.router, "/.well-known/oauth-protected-resource").await;
    assert_eq!(status, 200);
    assert_eq!(resource["resource"], BASE);
    assert_eq!(resource["authorization_servers"], json!([BASE]));
    let (status, server) = get_json(&h.router, "/.well-known/oauth-authorization-server").await;
    assert_eq!(status, 200);
    assert_eq!(server["issuer"], BASE);
    assert_eq!(server["token_endpoint"], format!("{BASE}/oauth/token"));
    assert_eq!(
        server["grant_types_supported"],
        json!(["authorization_code", "refresh_token", EXCHANGE])
    );
    assert_eq!(server["client_id_metadata_document_supported"], true);
    // health and the output links stay open: a link that names nothing is 404, not 401
    assert_eq!(get_json(&h.router, "/v1/health").await.0, 200);
    let (status, _) = get_json(&h.router, "/logs/demo/1/nothing").await;
    assert_eq!(status, 404);
}

/// MCP answers at the instance's `public_url` host as at a loopback one; any
/// other Host is refused (rmcp's guard against DNS rebinding).
#[tokio::test]
async fn mcp_answers_at_the_public_host_and_refuses_another() {
    let h = Harness::new();
    let token = exchanged(&h.router, AGENT).await;
    for (host, status) in [
        ("sandcastle.test:8080", 200),
        ("localhost", 200),
        ("evil.example", 403),
    ] {
        let mut request = mcp(Some(&token), "tools/list", json!({}));
        request.headers_mut().insert("host", host.parse().unwrap());
        let response = h.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status().as_u16(), status, "{host}");
    }
}

#[tokio::test]
async fn an_exchanged_token_names_the_instance_and_drives_the_tools() {
    let h = Harness::new();
    let (status, body) = exchange_at(&h.router, AGENT).await;
    assert_eq!(status, 200, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["issued_token_type"], ACCESS);
    // the exchange issues no refresh token
    assert!(body.get("refresh_token").is_none(), "{body}");
    assert_eq!(body["token_type"], "Bearer");
    assert_eq!(body["expires_in"], 3600);
    let token = body["access_token"].as_str().unwrap();
    let claims: Value = jsonwebtoken::dangerous::insecure_decode_claims(token).unwrap();
    assert_eq!(
        (&claims["iss"], &claims["aud"]),
        (&json!(BASE), &json!(BASE))
    );
    assert_eq!(claims["sub"], "demo-agent");
    let now = h.now().as_secs();
    assert_eq!(
        (claims["iat"].as_u64(), claims["exp"].as_u64()),
        (Some(now), Some(now + 3600))
    );

    let call =
        |tool: &'static str, arguments: Value| call_as(h.router.clone(), token, tool, arguments);
    let handle = call("create_staging", json!({"name": "demo"}))
        .await
        .unwrap();
    let seq = handle["seq"].as_u64().unwrap();
    h.run("demo", seq).await;
    let waited = call(
        "wait_staging",
        json!({"name": "demo", "seq": seq, "timeout_seconds": 0}),
    );
    assert_eq!(block(waited.await.unwrap()).status, Status::Ready);
    let got = call("get_staging", json!({"name": "demo"})).await.unwrap();
    assert_eq!(block(got).seq, seq);
    let listed = call("list_stagings", json!({})).await.unwrap();
    assert!(listed.to_string().contains("\"demo\""), "{listed}");
    let handle = call("destroy_staging", json!({"name": "demo"}))
        .await
        .unwrap();
    let seq = handle["seq"].as_u64().unwrap();
    h.run("demo", seq).await;
    let waited = call(
        "wait_staging",
        json!({"name": "demo", "seq": seq, "timeout_seconds": 0}),
    );
    assert_eq!(block(waited.await.unwrap()).status, Status::Destroyed);
}

#[tokio::test]
async fn a_command_with_a_second_accounts_token_records_that_account() {
    let h = Harness::new();
    let token = exchanged(&h.router, SECOND).await;
    let arguments = json!({"name": "demo", "request_id": "by-second"});
    call_as(h.router.clone(), &token, "create_staging", arguments)
        .await
        .unwrap();
    assert_eq!(h.receipt("by-second")["actor"], "second-agent");
}

#[tokio::test]
async fn a_refused_exchange_issues_nothing_and_says_the_same_for_any_refused_account() {
    let h = Harness::new();
    let outsider = exchange_at(&h.router, OUTSIDER).await;
    let unknown = exchange_at(&h.router, UNKNOWN).await;
    assert_eq!(outsider, unknown);
    assert_eq!(outsider.0, 400);
    let error: Value = serde_json::from_str(&outsider.1).unwrap();
    assert_eq!(error["error"], "invalid_request");
    let grant = ("grant_type", EXCHANGE);
    let typed = ("subject_token_type", ACCESS);
    let other_grant = ("grant_type", "client_credentials");
    let jwt = ("subject_token_type", "urn:ietf:params:oauth:token-type:jwt");
    for (fields, error) in [
        (
            vec![other_grant, ("subject_token", AGENT), typed],
            "unsupported_grant_type",
        ),
        (vec![grant, typed], "invalid_request"),
        (
            vec![grant, ("subject_token", AGENT), jwt],
            "invalid_request",
        ),
        (vec![grant, ("subject_token", AGENT)], "invalid_request"),
        // a repeated parameter never resolves to its last value
        (
            vec![
                grant,
                ("subject_token", UNKNOWN),
                ("subject_token", AGENT),
                typed,
            ],
            "invalid_request",
        ),
        (
            vec![other_grant, grant, ("subject_token", AGENT), typed],
            "invalid_request",
        ),
        (
            vec![grant, ("subject_token", AGENT), jwt, typed],
            "invalid_request",
        ),
    ] {
        let (status, body) = post_token(&h.router, &fields).await;
        assert_eq!(status, 400, "{fields:?}: {body}");
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["error"], error, "{fields:?}");
        assert!(body.get("access_token").is_none(), "{body}");
    }
    // GitHub was asked about the two tokens that reached it, and about no other
    assert_eq!(*h.github.asked.lock().unwrap(), [OUTSIDER, UNKNOWN]);
}

#[tokio::test]
async fn a_raw_github_token_and_forged_tokens_are_refused() {
    let h = Harness::new();
    let token = exchanged(&h.router, AGENT).await;
    assert_eq!(list(&h.router, Some(&token)).await.0, 200);
    // one character of the signature changed
    let at = token.rfind('.').unwrap() + 5;
    let swapped = if &token[at..=at] == "A" { "B" } else { "A" };
    let altered = format!("{}{swapped}{}", &token[..at], &token[at + 1..]);
    let far = 4_000_000_000;
    for (what, bad) in [
        ("a raw GitHub token", AGENT.to_owned()),
        ("an altered signature", altered),
        (
            "another audience",
            token_for(KEY, "demo-agent", "http://other.test", far),
        ),
        (
            "another key",
            token_for(b"some other signing key, 32 bytes", "demo-agent", BASE, far),
        ),
    ] {
        assert_eq!(
            list(&h.router, Some(&bad)).await,
            (401, Some(CHALLENGE.into())),
            "{what}"
        );
    }
}

#[tokio::test]
async fn a_token_lives_one_hour_on_the_clock() {
    let h = Harness::new();
    let token = exchanged(&h.router, AGENT).await;
    h.advance(3599);
    assert_eq!(list(&h.router, Some(&token)).await.0, 200);
    h.advance(1);
    assert_eq!(
        list(&h.router, Some(&token)).await,
        (401, Some(CHALLENGE.into()))
    );
}

#[tokio::test]
async fn an_account_out_of_allow_is_refused_with_its_live_token_and_changes_nothing() {
    let h = Harness::new();
    let token = exchanged(&h.router, AGENT).await;
    let removed = h.router_with(
        &CONFIG.replace("allow: [demo-agent, second-agent]", "allow: [second-agent]"),
        KEY,
    );
    let before = h.store.dump();
    let params = json!({"name": "create_staging", "arguments": {"name": "demo"}});
    let (status, _) = send(removed.clone(), mcp(Some(&token), "tools/call", params)).await;
    assert_eq!(status, 401);
    assert_eq!(exchange_at(&removed, AGENT).await.0, 400);
    assert_eq!(h.store.dump(), before);
    assert_eq!(h.executor.starts(), [] as [(std::string::String, u64); 0]);

    let restored = h.router_with(CONFIG, KEY);
    let created = call_as(restored, &token, "create_staging", json!({"name": "demo"})).await;
    assert_eq!(created.unwrap()["seq"], 1);
}

#[tokio::test]
async fn a_token_outlives_a_restart_on_the_key_kept_in_the_data_directory() {
    use sandcastle_local::secrets::{SIGNING_KEY, signing_key};
    use std::os::unix::fs::PermissionsExt;
    let h = Harness::new();
    let data = tempfile::tempdir().unwrap();
    let first = h.router_with(CONFIG, &signing_key(data.path()).unwrap());
    let token = exchanged(&first, AGENT).await;
    let mode = std::fs::metadata(data.path().join(SIGNING_KEY))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let second = h.router_with(CONFIG, &signing_key(data.path()).unwrap());
    assert_eq!(list(&second, Some(&token)).await.0, 200);
    let elsewhere = tempfile::tempdir().unwrap();
    let other = h.router_with(CONFIG, &signing_key(elsewhere.path()).unwrap());
    assert_eq!(list(&other, Some(&token)).await.0, 401);
}

#[tokio::test]
async fn no_github_token_is_kept_or_echoed() {
    let h = Harness::new();
    let mut answers = Vec::new();
    for github_token in [AGENT, OUTSIDER, UNKNOWN] {
        answers.push(exchange_at(&h.router, github_token).await.1);
    }
    let token = exchanged(&h.router, AGENT).await;
    let handle = call_as(
        h.router.clone(),
        &token,
        "create_staging",
        json!({"name": "demo"}),
    );
    let seq = handle.await.unwrap()["seq"].as_u64().unwrap();
    h.run("demo", seq).await;
    let logs = call_as(
        h.router.clone(),
        &token,
        "get_staging_logs",
        json!({"name": "demo", "seq": seq}),
    );
    answers.push(logs.await.unwrap().to_string());
    let mut kept: Vec<String> = answers;
    for (key, record) in h.store.dump() {
        kept.push(key);
        kept.push(String::from_utf8_lossy(&record.value).into_owned());
    }
    kept.extend(h.said());
    for github_token in [AGENT, OUTSIDER, UNKNOWN] {
        assert!(
            !kept.iter().any(|k| k.contains(github_token)),
            "{github_token}"
        );
    }
}
