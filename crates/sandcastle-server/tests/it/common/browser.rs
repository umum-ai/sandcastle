//! A browser on the router, and the requests of the browser flow
//! (`/authorize`, the consent, the callback, `/oauth/token`) as the tests of
//! that flow send them.

use std::collections::BTreeMap;

use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use sandcastle_core::pkce::s256;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{BASE, Harness, mcp, query_of, send};

pub const CLIENT: &str = "demo-client";
pub const OTHER: &str = "other-client";
pub const REDIRECT: &str = "http://client.test/callback?app=1";
pub const OTHER_REDIRECT: &str = "http://client.test/other";
pub const VERIFIER: &str = "the-verifier-of-the-demo-client-0123456789-abcdef";
pub const STATE: &str = "client state & more";

/// An answer: status, the headers that matter here, and the body.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    pub location: Option<String>,
    pub cookie: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub body: String,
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

/// A browser on the router: it keeps the cookie it is given and records
/// every answer.
pub struct Browser {
    pub router: Router,
    pub cookie: Option<String>,
    pub seen: Vec<String>,
}

impl Browser {
    pub fn new(router: &Router) -> Self {
        Self {
            router: router.clone(),
            cookie: None,
            seen: Vec::new(),
        }
    }

    pub async fn send(&mut self, request: axum::http::request::Builder, body: Body) -> Answer {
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
    pub async fn get(&mut self, url: &str) -> Answer {
        let path = url.strip_prefix(BASE).unwrap_or(url);
        self.send(Request::get(path), Body::empty()).await
    }

    pub async fn post(&mut self, path: &str, fields: &[(&str, &str)]) -> Answer {
        let request =
            Request::post(path).header("content-type", "application/x-www-form-urlencoded");
        self.send(request, Body::from(form(fields))).await
    }

    /// Answers the consent page with `decision`.
    pub async fn decide(&mut self, consent: &Answer, decision: &str) -> Answer {
        let id = pending_id(consent);
        self.post("/authorize", &[("id", &id), ("decision", decision)])
            .await
    }
}

pub fn form(fields: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish()
}

/// The pending authorization's id in the consent page's form.
pub fn pending_id(consent: &Answer) -> String {
    let at = consent.body.find("name=\"id\" value=\"").unwrap() + 17;
    consent.body[at..].split('"').next().unwrap().to_owned()
}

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
