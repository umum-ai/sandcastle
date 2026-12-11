//! The requests of the browser flow (`/authorize`, the consent, the
//! callback, `/oauth/token`) as this crate's tests of that flow send them.

use std::collections::BTreeMap;

use axum::{Router, body::Body, http::Request};
use sandcastle_core::pkce::s256;
use serde_json::{Value, json};

use super::shared::browser::{Answer, Browser, form};
use super::shared::{Harness, mcp, query_of, send};

pub const CLIENT: &str = "demo-client";

pub const OTHER: &str = "other-client";

pub const REDIRECT: &str = "http://client.test/callback?app=1";

pub const OTHER_REDIRECT: &str = "http://client.test/other";

pub const VERIFIER: &str = "the-verifier-of-the-demo-client-0123456789-abcdef";

pub const STATE: &str = "client state & more";

/// `/authorize` of `client` with `redirect`, the client's state and the
/// challenge of `VERIFIER`, with `extra` parameters, less those named in
/// `without`.
pub fn authorize(client: &str, redirect: &str, extra: &[(&str, &str)], without: &[&str]) -> String {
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
pub async fn consent(b: &mut Browser) -> Answer {
    let page = b.get(&authorize(CLIENT, REDIRECT, &[], &[])).await;
    assert_eq!(page.status, 200, "{page:?}");
    page
}

/// The demo client's request through the consent: the URL of GitHub's user
/// authorization the browser is sent to.
pub async fn to_github(b: &mut Browser) -> String {
    let page = consent(b).await;
    let approved = b.decide(&page, "approve").await;
    assert_eq!(approved.status, 303, "{approved:?}");
    approved.location.unwrap()
}

/// The whole flow for `login`: the parameters the client gets back.
pub async fn flow(h: &Harness, b: &mut Browser, login: &str) -> BTreeMap<String, String> {
    let github = to_github(b).await;
    let back = h.github.approve(&github, login);
    b.get(&back).await.at_client()
}

/// A code of the demo client for demo-agent.
pub async fn fresh_code(h: &Harness) -> String {
    let mut b = Browser::new(&h.router);
    let params = flow(h, &mut b, "demo-agent").await;
    assert_eq!(params["state"], STATE);
    params["code"].clone()
}

/// `POST /oauth/token` with the form `fields`: status and body.
pub async fn post_token(router: &Router, fields: &[(&str, &str)]) -> (u16, Value) {
    let request = Request::post("/oauth/token")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(form(fields)))
        .unwrap();
    let (status, body) = send(router.clone(), request).await;
    (status, serde_json::from_str(&body).unwrap())
}

/// The redemption of `code` by the demo client, with `changed` fields.
pub async fn redeem(router: &Router, code: &str, changed: &[(&str, &str)]) -> (u16, Value) {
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

pub async fn mcp_status(router: &Router, token: &str) -> u16 {
    send(router.clone(), mcp(Some(token), "tools/list", json!({})))
        .await
        .0
}

impl Answer {
    /// The parameters the browser is sent back to the client with: asserts
    /// that it goes to `REDIRECT` (its own query kept).
    pub fn at_client(&self) -> BTreeMap<String, String> {
        assert_eq!(self.status, 303, "{self:?}");
        let location = self.location.as_deref().unwrap();
        assert!(
            location.starts_with("http://client.test/callback?app=1&"),
            "{location}"
        );
        query_of(location)
    }

    /// Asserts an OAuth error at the client with the client's state, and no code.
    pub fn error_at_client(&self, error: &str) {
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
    pub fn error_page(&self) {
        assert_eq!(self.status, 400, "{self:?}");
        assert!(self.location.is_none());
        assert!(self.body.contains("Authorization refused"), "{}", self.body);
    }
}
