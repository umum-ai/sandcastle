//! Sandcastle's own access tokens (PRD §11.2, headless half): the RFC 8693
//! token exchange at `POST /oauth/token`, the bearer check in front of
//! `/mcp` with its RFC 9728 challenge, and the discovery documents (RFC 9728
//! Protected Resource Metadata, RFC 8414 Authorization Server Metadata).
//!
//! A token is a JWT signed with the instance's key (HS256): `iss` = `aud` =
//! the config's `public_url`, `sub` = the GitHub account, `exp` = one hour
//! after its issue on the injected clock. A GitHub token presented for exchange
//! goes only to GitHub's `GET /user`: it is never stored, logged or echoed.

use std::{collections::HashMap, sync::Arc};

use axum::{
    Form, Json,
    extract::{Request, State, rejection::FormRejection},
    http::{
        HeaderValue, StatusCode,
        header::{AUTHORIZATION, CACHE_CONTROL, PRAGMA, WWW_AUTHENTICATE},
    },
    middleware::Next,
    response::{IntoResponse, Response},
};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use sandcastle_core::ops::Ops;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::Account;

pub const TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
pub const ACCESS_TOKEN: &str = "urn:ietf:params:oauth:token-type:access_token";
/// How long a token lives, in seconds.
pub const LIFETIME: u64 = 3600;

/// What the router's auth needs: the core (config, clock, GitHub) and the
/// signing key.
#[derive(Clone)]
pub struct Auth {
    ops: Arc<Ops>,
    encoding: EncodingKey,
    decoding: DecodingKey,
}

#[derive(Debug, Serialize, Deserialize)]
struct Claims {
    iss: String,
    aud: String,
    sub: String,
    iat: u64,
    exp: u64,
}

impl Auth {
    /// Panics on an empty key (the adapter's key is never one).
    pub fn new(ops: Arc<Ops>, key: &[u8]) -> Self {
        Self {
            ops,
            encoding: EncodingKey::from_secret(key).expect("a signing key"),
            decoding: DecodingKey::from_secret(key).expect("a signing key"),
        }
    }

    fn url(&self) -> &str {
        &self.ops.config.public_url
    }

    fn issue(&self, account: &str) -> String {
        let now = self.ops.clock.now().as_secs();
        let claims = Claims {
            iss: self.url().into(),
            aud: self.url().into(),
            sub: account.into(),
            iat: now,
            exp: now + LIFETIME,
        };
        jsonwebtoken::encode(&Header::default(), &claims, &self.encoding)
            .expect("HS256 signs any claims")
    }

    /// The account of a token this instance signed for itself, unexpired on
    /// the injected clock, whose account `allow` still holds.
    fn account(&self, token: &str) -> Option<String> {
        let mut validation = Validation::new(Algorithm::HS256);
        // Expiry is judged on the injected clock below, not the system's.
        validation.validate_exp = false;
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.set_issuer(&[self.url()]);
        validation.set_audience(&[self.url()]);
        let claims = jsonwebtoken::decode::<Claims>(token, &self.decoding, &validation)
            .ok()?
            .claims;
        let live = self.ops.clock.now().as_secs() < claims.exp;
        (live && self.ops.config.allow.contains(&claims.sub)).then_some(claims.sub)
    }

    fn challenge(&self) -> Response {
        let value = format!(
            "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource\"",
            self.url()
        );
        let mut response = StatusCode::UNAUTHORIZED.into_response();
        if let Ok(value) = HeaderValue::from_str(&value) {
            response.headers_mut().insert(WWW_AUTHENTICATE, value);
        }
        response
    }
}

/// Only a live token of this instance for an allowed account passes; the
/// handlers see its account. Anything else gets the 401 challenge and
/// reaches nothing.
pub async fn require_token(State(auth): State<Auth>, mut request: Request, next: Next) -> Response {
    let account = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .and_then(|token| auth.account(token));
    match account {
        Some(account) => {
            request.extensions_mut().insert(Account(account));
            next.run(request).await
        }
        None => auth.challenge(),
    }
}

fn oauth_error(status: StatusCode, error: &str, description: &str) -> Response {
    let body = json!({"error": error, "error_description": description});
    (status, [(CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

/// `POST /oauth/token`: RFC 8693 token exchange of a GitHub access token of
/// an allowed account for a token of this instance.
pub async fn token(
    State(auth): State<Auth>,
    form: Result<Form<Vec<(String, String)>>, FormRejection>,
) -> Response {
    let bad = |description| oauth_error(StatusCode::BAD_REQUEST, "invalid_request", description);
    let Ok(Form(fields)) = form else {
        return bad("the request is not a form (application/x-www-form-urlencoded)");
    };
    // RFC 6749 §3.2: a parameter sent twice is an invalid request, never last-wins.
    let mut form = HashMap::new();
    for (name, value) in fields {
        if form.insert(name, value).is_some() {
            return bad("a parameter is repeated");
        }
    }
    match form.get("grant_type").map(String::as_str) {
        Some(TOKEN_EXCHANGE) => {}
        None => return bad("grant_type is missing"),
        Some(_) => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "unsupported_grant_type",
                "the only grant is urn:ietf:params:oauth:grant-type:token-exchange",
            );
        }
    }
    let Some(github_token) = form.get("subject_token").filter(|t| !t.is_empty()) else {
        return bad("subject_token is missing");
    };
    if form.get("subject_token_type").map(String::as_str) != Some(ACCESS_TOKEN) {
        return bad("subject_token_type must be urn:ietf:params:oauth:token-type:access_token");
    }
    let account = match auth.ops.github.user(github_token).await {
        Ok(account) => account,
        Err(e) => {
            // `GitHub::user` names no token in its errors.
            eprintln!("token exchange: GitHub did not tell the account: {e:#}");
            return oauth_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "temporarily_unavailable",
                "GitHub did not tell the account of the subject_token",
            );
        }
    };
    // A token GitHub refuses and an account outside `allow` get the same answer.
    let Some(account) = account.filter(|a| auth.ops.config.allow.contains(a)) else {
        return bad("the subject_token names no account allowed on this instance");
    };
    let body = json!({
        "access_token": auth.issue(&account),
        "issued_token_type": ACCESS_TOKEN,
        "token_type": "Bearer",
        "expires_in": LIFETIME,
    });
    (
        [(CACHE_CONTROL, "no-store"), (PRAGMA, "no-cache")],
        Json(body),
    )
        .into_response()
}

/// RFC 9728: the instance is the resource and its own authorization server.
pub async fn protected_resource(State(auth): State<Auth>) -> Json<serde_json::Value> {
    Json(json!({
        "resource": auth.url(),
        "authorization_servers": [auth.url()],
        "bearer_methods_supported": ["header"],
    }))
}

/// RFC 8414: the token endpoint and its one grant (no authorization
/// endpoint until the browser flow).
pub async fn authorization_server(State(auth): State<Auth>) -> Json<serde_json::Value> {
    Json(json!({
        "issuer": auth.url(),
        "token_endpoint": format!("{}/oauth/token", auth.url()),
        "grant_types_supported": [TOKEN_EXCHANGE],
        "response_types_supported": [],
        "token_endpoint_auth_methods_supported": ["none"],
    }))
}
