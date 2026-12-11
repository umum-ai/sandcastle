//! Who may call: the bearer check before every path but health, the acts
//! of approvers alone, and the link password on full output.

use super::*;

/// Every route under /v1 but health, a known method on it and one it lacks,
/// an unknown path.
const GUARDED: [(&str, &str); 11] = [
    ("GET", "/v1/stagings"),
    ("POST", "/v1/stagings"),
    ("GET", "/v1/stagings/demo"),
    ("DELETE", "/v1/stagings/demo"),
    ("GET", "/v1/stagings/demo/wait?seq=1&timeout_seconds=0"),
    ("GET", "/v1/stagings/demo/logs?seq=1"),
    ("PATCH", "/v1/stagings/demo"),
    ("GET", "/v1/nope"),
    ("GET", "/v1/stagings/%FF"),
    ("POST", "/v1"),
    ("PATCH", "/v1/health"),
];

/// `POST /v1/approvals/{id}` behind the bearer check: an account that is no
/// approver is refused with `not_approver` (403) whatever the id, and an
/// approver's id that no staging waits on with `unknown_approval` (404),
/// each changing nothing. (MCP lists its six tools alone: surface.rs.)
#[tokio::test]
async fn an_approval_is_the_approvers_and_only_of_an_id_a_staging_waits_on() {
    let h = Harness::new();
    let path = "/v1/approvals/0123456789abcdef";
    let before = h.store.dump();
    rest(&h, "POST", path, "").await.error(403, "not_approver");
    let approver = token_for(KEY, APPROVER, BASE, 4_000_000_000);
    let reply = send_as(&h.router, Some(&approver), "POST", path, &[], "").await;
    reply.error(404, "unknown_approval");
    unauthorized(
        &send_as(&h.router, None, "POST", path, &[], "").await,
        "POST",
    );
    rest(&h, "GET", path, "")
        .await
        .error(405, "method_not_allowed");
    assert_eq!(h.store.dump(), before);
}

/// The configs' views and approval behind the bearer check: `GET
/// /v1/config` answers `{current, pending}` to any authenticated caller
/// (here the harness's config, approved, and nothing pending);
/// `POST /v1/config/{id}` refuses an account that is no approver with
/// `not_approver` (403) whatever the id, and an approver's id that was
/// never pending with `unknown_config` (404), each changing nothing. (MCP
/// lists its six tools alone: surface.rs.)
#[tokio::test]
async fn the_configs_are_seen_by_any_caller_and_approved_by_approvers_alone() {
    let h = Harness::new();
    let before = h.store.dump();
    let approver = token_for(KEY, APPROVER, BASE, 4_000_000_000);
    let current = |text: &str| {
        let text = text.replace("{instance}", &h.instance);
        let id = sandcastle_core::config::config_id(text.as_bytes());
        let commit = sha(&format!("control-{id}"));
        json!({"current": {"id": id, "commit": commit}, "pending": null})
    };
    for token in [&*TOKEN, &approver] {
        let reply = send_as(&h.router, Some(token), "GET", "/v1/config", &[], "").await;
        assert_eq!(ok(&reply), current(CONFIG));
    }
    let path = "/v1/config/0123456789abcdef";
    let message = rest(&h, "POST", path, "").await.error(403, "not_approver");
    assert!(
        message.contains("demo-agent is not an approver"),
        "{message}"
    );
    let reply = send_as(&h.router, Some(&approver), "POST", path, &[], "").await;
    let message = reply.error(404, "unknown_config");
    assert!(message.contains("0123456789abcdef"), "{message}");
    for (method, path) in [("GET", "/v1/config"), ("POST", path)] {
        unauthorized(
            &send_as(&h.router, None, method, path, &[], "").await,
            method,
        );
    }
    rest(&h, "GET", path, "")
        .await
        .error(405, "method_not_allowed");
    // an approver outside `allow` sees and approves configs, and runs no
    // staging operation
    assert_eq!(h.store.dump(), before);
    let text = CONFIG.replace("allow: [demo-agent, second-agent]", "allow: [demo-agent]");
    let outside = h.router_with(&text, KEY);
    let before = h.store.dump();
    let reply = send_as(&outside, Some(&approver), "GET", "/v1/config", &[], "").await;
    assert_eq!(ok(&reply), current(&text));
    let reply = send_as(&outside, Some(&approver), "POST", path, &[], "").await;
    reply.error(404, "unknown_config");
    for (method, path) in [("GET", "/v1/stagings"), ("POST", "/v1/stagings")] {
        unauthorized(
            &send_as(&outside, Some(&approver), method, path, &[], "").await,
            method,
        );
    }
    assert_eq!(h.store.dump(), before);
}

#[tokio::test]
async fn without_a_valid_token_every_v1_path_but_health_gets_the_challenge() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    // a token of demo-agent got by exchange, expired an hour on
    let exchange = [
        (
            "grant_type",
            "urn:ietf:params:oauth:grant-type:token-exchange",
        ),
        ("subject_token", GITHUB_USERS[0].0),
        (
            "subject_token_type",
            "urn:ietf:params:oauth:token-type:access_token",
        ),
    ];
    let (status, body) = browser::post_token(&h.router, &exchange).await;
    assert_eq!(status, 200, "{body}");
    let expired = body["access_token"].as_str().unwrap().to_owned();
    h.advance(3600);
    let removed = h.router_with(
        &CONFIG.replace("allow: [demo-agent, second-agent]", "allow: [second-agent]"),
        KEY,
    );
    let other_key = token_for(
        b"another instance's key of 32 b..",
        "demo-agent",
        BASE,
        4_000_000_000,
    );
    let body = json!({"name": "intruder"}).to_string();
    let before = h.store.dump();
    for (router, token) in [
        (&h.router, None),
        (&h.router, Some("wrong")),
        (&h.router, Some(GITHUB_USERS[0].0)),
        (&h.router, Some(expired.as_str())),
        (&h.router, Some(other_key.as_str())),
        (&removed, Some(TOKEN.as_str())),
    ] {
        for (method, path) in GUARDED.iter().copied().chain([("HEAD", "/v1/stagings")]) {
            let reply = send_as(router, token, method, path, &[], &body).await;
            unauthorized(&reply, method);
        }
        let reply = send_as(router, token, "HEAD", "/v1/nope", &[], "").await;
        unauthorized(&reply, "HEAD");
    }
    // a scheme other than Bearer is no token
    let basic = [(
        "authorization",
        HeaderValue::from_static("Basic ZGVtbzpkZW1v"),
    )];
    unauthorized(
        &send_as(&h.router, None, "GET", "/v1/stagings", &basic, "").await,
        "GET",
    );
    assert_eq!(h.store.dump(), before);
    let health = send_as(&h.router, None, "GET", "/v1/health", &[], "").await;
    assert_eq!(
        (health.status, health.json()),
        (
            200,
            json!({"status": "ok", "version": env!("CARGO_PKG_VERSION")})
        )
    );
}

#[tokio::test]
async fn tokens_of_both_flows_open_a_rest_read() {
    let h = Harness::new();
    let exchange = [
        (
            "grant_type",
            "urn:ietf:params:oauth:grant-type:token-exchange",
        ),
        ("subject_token", GITHUB_USERS[1].0),
        (
            "subject_token_type",
            "urn:ietf:params:oauth:token-type:access_token",
        ),
    ];
    let (status, body) = browser::post_token(&h.router, &exchange).await;
    assert_eq!(status, 200, "{body}");
    let exchanged = body["access_token"].as_str().unwrap().to_owned();
    let code = browser::fresh_code(&h).await;
    let (status, body) = browser::redeem(&h.router, &code, &[]).await;
    assert_eq!(status, 200, "{body}");
    let browsed = body["access_token"].as_str().unwrap().to_owned();
    for token in [exchanged, browsed] {
        let reply = send_as(&h.router, Some(&token), "GET", "/v1/stagings", &[], "").await;
        assert_eq!(ok(&reply), json!({"stagings": []}));
    }
    // a HEAD that passes answers the GET's status and headers, no body
    let head = send_as(&h.router, Some(&TOKEN), "HEAD", "/v1/stagings", &[], "").await;
    assert_eq!((head.status, head.body.as_str()), (200, ""));
    let head = send_as(
        &h.router,
        Some(&TOKEN),
        "HEAD",
        "/v1/stagings/nope",
        &[],
        "",
    )
    .await;
    assert_eq!((head.status, head.body.as_str()), (404, ""));
}

const LINK_PASSWORD: &str = "the stand's link pass-0123";

/// `Authorization: Basic` of `user:password`.
fn basic(user: &str, password: &str) -> HeaderValue {
    HeaderValue::from_str(&format!("Basic {}", encode(&format!("{user}:{password}")))).unwrap()
}

fn encode(text: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(text)
}

#[tokio::test]
async fn the_link_password_guards_full_output_and_shows_nowhere() {
    let h = Harness::new();
    let output = "#1 step\nERROR: the build failed";
    *h.builder.fail.lock().unwrap() = Some(output.into());
    create(&h, "demo", json!({})).await;
    Box::pin(run_ticking(&h, "demo", 1)).await;
    let result = get(&h, "demo").await;
    let link = result["error"]["links"][0].as_str().unwrap().to_owned();
    let path = link.strip_prefix(BASE).unwrap();
    // unset: the link opens as it always did
    assert_eq!(
        h.open(&link).await,
        (200, "text/plain; charset=utf-8".into(), output.into())
    );

    let guarded = sandcastle_server::router(h.ops.clone(), KEY, Some(LINK_PASSWORD), None);
    let mut seen = Vec::new();
    let mut open = async |headers: &[(&str, HeaderValue)]| {
        let reply = send_as(&guarded, None, "GET", path, headers, "").await;
        seen.push(format!("{:?} {}", reply.headers, reply.body));
        reply
    };
    let right = [
        basic("anyone", LINK_PASSWORD),
        basic("", LINK_PASSWORD),
        HeaderValue::from_str(
            &basic("x", LINK_PASSWORD)
                .to_str()
                .unwrap()
                .replace("Basic", "basic"),
        )
        .unwrap(),
    ];
    let wrong = [
        None,
        Some(basic("anyone", "not the password")),
        Some(basic("anyone", &LINK_PASSWORD.to_uppercase())),
        Some(basic(LINK_PASSWORD, "")),
        Some(HeaderValue::from_str(&format!("Bearer {}", *TOKEN)).unwrap()),
        Some(HeaderValue::from_static("Basic !!not-base64!!")),
        // the password alone, with no user name and colon before it
        Some(HeaderValue::from_str(&format!("Basic {}", encode(LINK_PASSWORD))).unwrap()),
    ];
    for header in &wrong {
        let headers: Vec<_> = header
            .iter()
            .map(|v| ("authorization", v.clone()))
            .collect();
        let reply = open(&headers).await;
        assert_eq!(reply.status, 401, "{header:?}: {reply:?}");
        assert_eq!(
            reply.headers["www-authenticate"],
            r#"Basic realm="Sandcastle output", charset="UTF-8""#
        );
        assert!(!reply.body.contains("ERROR"), "{reply:?}");
    }
    for header in &right {
        let reply = open(&[("authorization", header.clone())]).await;
        assert_eq!(
            (reply.status, reply.body.as_str()),
            (200, output),
            "{header:?}"
        );
    }
    // the links in answers do not change, and nothing answers or says the password
    let answers = [
        send_as(&guarded, Some(&TOKEN), "GET", "/v1/stagings/demo", &[], "").await,
        send_as(
            &guarded,
            Some(&TOKEN),
            "GET",
            "/v1/stagings/demo/logs?seq=1",
            &[],
            "",
        )
        .await,
    ];
    assert_eq!(answers[0].json(), result);
    assert_eq!(Ok(answers[1].json()), h.logs("demo", 1).await);
    seen.extend(
        answers
            .iter()
            .map(|a| format!("{:?} {}", a.headers, a.body)),
    );
    seen.extend(h.said());
    let credentials: Vec<_> = right
        .iter()
        .map(|v| v.to_str().unwrap()[6..].to_owned())
        .collect();
    for line in &seen {
        assert!(!line.contains(LINK_PASSWORD), "{line}");
        for credential in &credentials {
            assert!(!line.contains(credential.as_str()), "{line}");
        }
    }
}
