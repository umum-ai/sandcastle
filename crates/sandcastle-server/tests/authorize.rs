//! The browser flow of PRD §11.2 on the real router and core, for
//! pre-registered clients: `/authorize` with PKCE, Sandcastle's consent page,
//! the GitHub App's user authorization (the GitHub double), the callback, and
//! the code redeemed at `/oauth/token` for an access token of `/mcp`.

mod common;

use std::collections::BTreeMap;

use axum::{Router, body::Body, http::Request};
use common::{BASE, CONFIG, GITHUB_APP_SECRET, Harness, KEY, call_as, mcp, query_of, send};
use http_body_util::BodyExt;
use sandcastle_core::pkce::s256;
use serde_json::{Value, json};
use tower::ServiceExt;

const CLIENT: &str = "demo-client";
const OTHER: &str = "other-client";
const REDIRECT: &str = "http://client.test/callback?app=1";
const OTHER_REDIRECT: &str = "http://client.test/other";
const VERIFIER: &str = "the-verifier-of-the-demo-client-0123456789-abcdef";
const STATE: &str = "client state & more";

/// An answer: status, the headers that matter here, and the body.
#[derive(Debug, Clone)]
struct Answer {
    status: u16,
    location: Option<String>,
    cookie: Option<String>,
    headers: BTreeMap<String, String>,
    body: String,
}

impl Answer {
    /// The parameters the browser is sent back to the client with: asserts
    /// that it goes to `REDIRECT` (its own query kept).
    fn at_client(&self) -> BTreeMap<String, String> {
        assert_eq!(self.status, 303, "{self:?}");
        let location = self.location.as_deref().unwrap();
        assert!(
            location.starts_with("http://client.test/callback?app=1&"),
            "{location}"
        );
        query_of(location)
    }

    /// Asserts an OAuth error at the client with the client's state, and no code.
    fn error_at_client(&self, error: &str) {
        let params = self.at_client();
        assert_eq!(
            params.get("error").map(String::as_str),
            Some(error),
            "{params:?}"
        );
        assert_eq!(params.get("state").map(String::as_str), Some(STATE));
        assert!(!params.contains_key("code"), "{params:?}");
    }

    /// Asserts Sandcastle's error page: no redirect.
    fn error_page(&self) {
        assert_eq!(self.status, 400, "{self:?}");
        assert!(self.location.is_none());
        assert!(self.body.contains("Authorization refused"), "{}", self.body);
    }
}

/// A browser on the router: it keeps the cookie it is given and records
/// every answer.
struct Browser {
    router: Router,
    cookie: Option<String>,
    seen: Vec<String>,
}

impl Browser {
    fn new(router: &Router) -> Self {
        Self {
            router: router.clone(),
            cookie: None,
            seen: Vec::new(),
        }
    }

    async fn send(&mut self, request: axum::http::request::Builder, body: Body) -> Answer {
        let request = match &self.cookie {
            Some(cookie) => request.header("cookie", format!("other=1; {cookie}")),
            None => request,
        };
        let response = self
            .router
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let headers: BTreeMap<String, String> = response
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap().to_owned()))
            .collect();
        let status = response.status().as_u16();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let answer = Answer {
            status,
            location: headers.get("location").cloned(),
            cookie: headers.get("set-cookie").cloned(),
            headers,
            body: String::from_utf8(body.to_vec()).unwrap(),
        };
        if let Some(set) = &answer.cookie {
            self.cookie = Some(set.split(';').next().unwrap().to_owned());
        }
        self.seen.push(format!("{answer:?}"));
        answer
    }

    /// GETs a path, or an absolute URL of the instance.
    async fn get(&mut self, url: &str) -> Answer {
        let path = url.strip_prefix(BASE).unwrap_or(url);
        self.send(Request::get(path), Body::empty()).await
    }

    async fn post(&mut self, path: &str, fields: &[(&str, &str)]) -> Answer {
        let request =
            Request::post(path).header("content-type", "application/x-www-form-urlencoded");
        self.send(request, Body::from(form(fields))).await
    }

    /// Answers the consent page with `decision`.
    async fn decide(&mut self, consent: &Answer, decision: &str) -> Answer {
        let id = pending_id(consent);
        self.post("/authorize", &[("id", &id), ("decision", decision)])
            .await
    }
}

fn form(fields: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish()
}

/// The pending authorization's id in the consent page's form.
fn pending_id(consent: &Answer) -> String {
    let at = consent.body.find("name=\"id\" value=\"").unwrap() + 17;
    consent.body[at..].split('"').next().unwrap().to_owned()
}

/// `/authorize` of `client` with `redirect`, the client's state and the
/// challenge of `VERIFIER`, with `extra` parameters, less those named in
/// `without`.
fn authorize(client: &str, redirect: &str, extra: &[(&str, &str)], without: &[&str]) -> String {
    let challenge = s256(VERIFIER);
    let mut fields = vec![
        ("response_type", "code"),
        ("client_id", client),
        ("redirect_uri", redirect),
        ("state", STATE),
        ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"),
    ];
    fields.retain(|(name, _)| !without.contains(name) && !extra.iter().any(|(n, _)| n == name));
    fields.extend_from_slice(extra);
    format!("/authorize?{}", form(&fields))
}

/// The consent page of the demo client's valid request.
async fn consent(b: &mut Browser) -> Answer {
    let page = b.get(&authorize(CLIENT, REDIRECT, &[], &[])).await;
    assert_eq!(page.status, 200, "{page:?}");
    page
}

/// The demo client's request through the consent: the URL of GitHub's user
/// authorization the browser is sent to.
async fn to_github(b: &mut Browser) -> String {
    let page = consent(b).await;
    let approved = b.decide(&page, "approve").await;
    assert_eq!(approved.status, 303, "{approved:?}");
    approved.location.unwrap()
}

/// The whole flow for `login`: the parameters the client gets back.
async fn flow(h: &Harness, b: &mut Browser, login: &str) -> BTreeMap<String, String> {
    let github = to_github(b).await;
    let back = h.github.approve(&github, login);
    b.get(&back).await.at_client()
}

/// A code of the demo client for demo-agent.
async fn fresh_code(h: &Harness) -> String {
    let mut b = Browser::new(&h.router);
    let params = flow(h, &mut b, "demo-agent").await;
    assert_eq!(params["state"], STATE);
    params["code"].clone()
}

/// `POST /oauth/token` with the form `fields`: status and body.
async fn post_token(router: &Router, fields: &[(&str, &str)]) -> (u16, Value) {
    let request = Request::post("/oauth/token")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(form(fields)))
        .unwrap();
    let (status, body) = send(router.clone(), request).await;
    (status, serde_json::from_str(&body).unwrap())
}

/// The redemption of `code` by the demo client, with `changed` fields.
async fn redeem(router: &Router, code: &str, changed: &[(&str, &str)]) -> (u16, Value) {
    let mut fields = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("client_id", CLIENT),
        ("redirect_uri", REDIRECT),
        ("code_verifier", VERIFIER),
    ];
    fields.retain(|(name, _)| !changed.iter().any(|(n, _)| n == name));
    fields.extend_from_slice(changed);
    post_token(router, &fields).await
}

async fn mcp_status(router: &Router, token: &str) -> u16 {
    send(router.clone(), mcp(Some(token), "tools/list", json!({})))
        .await
        .0
}

#[tokio::test]
async fn the_metadata_names_the_authorization_endpoint_code_s256_and_both_grants() {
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
            "urn:ietf:params:oauth:grant-type:token-exchange"
        ])
    );
    assert_eq!(
        server["token_endpoint_auth_methods_supported"],
        json!(["none"])
    );
    for absent in [
        "registration_endpoint",
        "client_id_metadata_document_supported",
    ] {
        assert!(server.get(absent).is_none(), "{absent}");
    }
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
    let prefixed = h.router_with(
        &CONFIG.replace(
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
    b.get(&h.github.deny(&github))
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

    let https = h.router_with(
        &CONFIG.replace("http://sandcastle.test:8080/", "https://sandcastle.test/"),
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
    statuses.sort();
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
