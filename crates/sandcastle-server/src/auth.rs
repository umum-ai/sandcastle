//! Sandcastle issues its own access tokens at `POST /oauth/token`.
//!
//! Clients use RFC 8693 token exchange or the browser flow's code and
//! refresh grants. Each MCP request checks its bearer against the current
//! config's `allow` list.
//! Before the first config is approved, a valid token reaches the staging
//! operation, which returns `no_config`.
//! The RFC 9728 challenge points to the protected resource metadata. Clients can
//! also discover the authorization server's endpoints through RFC 8414.
//!
//! A token is a JWT signed with the instance's key (HS256): `iss` = `aud` =
//! the config's `public_url`, `sub` = the GitHub account, `exp` = one hour
//! after its issue on the injected clock. A GitHub token presented for exchange
//! goes only to GitHub's `GET /user`: it is never stored, logged or echoed.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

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
use sandcastle_core::{ops::Ops, pkce};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Account, authorize::Flow};

pub const TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
pub const AUTHORIZATION_CODE: &str = "authorization_code";
pub const REFRESH_TOKEN: &str = "refresh_token";
pub const ACCESS_TOKEN: &str = "urn:ietf:params:oauth:token-type:access_token";
/// How long a token lives, in seconds.
pub const LIFETIME: u64 = 3600;

/// What the router's auth needs.
///
/// The core (config, clock, GitHub), the
/// signing key and the browser flow's pending authorizations and codes (in
/// memory: a restart of `serve` loses them, and the person starts again).
#[derive(Clone)]
pub struct Auth {
    pub(crate) ops: Arc<Ops>,
    encoding: EncodingKey,
    decoding: DecodingKey,
    pub(crate) flow: Arc<Mutex<Flow>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Claims {
    iss: String,
    aud: String,
    sub: String,
    iat: u64,
    exp: u64,
    /// Unique per issue: a refresh in the same second as the token it
    /// replaces still gives a new one (signing is deterministic).
    jti: String,
}

impl Auth {
    /// # Panics
    ///
    /// On an empty key (the adapter's key is never one).
    pub fn new(ops: Arc<Ops>, key: &[u8]) -> Self {
        Self {
            ops,
            encoding: EncodingKey::from_secret(key).expect("a signing key"),
            decoding: DecodingKey::from_secret(key).expect("a signing key"),
            flow: Arc::default(),
        }
    }

    pub(crate) fn url(&self) -> &str {
        &self.ops.settings.public_url
    }

    /// Whether `account` may hold a token of this instance: the current
    /// config's `allow` lists it, or it is an approver (who needs one to
    /// approve, also while nothing is approved). Read at each use.
    pub(crate) fn allowed(&self, account: &str) -> bool {
        self.ops.allowed(account) || self.ops.approver(account)
    }

    pub(crate) fn issue(&self, account: &str) -> String {
        let now = self.ops.clock.now().as_secs();
        let claims = Claims {
            iss: self.url().into(),
            aud: self.url().into(),
            sub: account.into(),
            iat: now,
            exp: now + LIFETIME,
            jti: pkce::random(),
        };
        jsonwebtoken::encode(&Header::default(), &claims, &self.encoding)
            .expect("HS256 signs any claims")
    }

    /// The account of a token this instance signed for itself, unexpired on
    /// the injected clock, whose account the current config's `allow` holds
    /// (or, where `approvers` admits them, that is an approver). While
    /// nothing is approved any such token passes, for the call to be
    /// refused `no_config`.
    fn account(&self, token: &str, approvers: bool) -> Option<String> {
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
        let admitted = if approvers {
            self.allowed(&claims.sub)
        } else {
            self.ops.allowed(&claims.sub) || matches!(self.ops.current(), Ok(None))
        };
        (live && admitted).then_some(claims.sub)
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
pub async fn require_token(State(auth): State<Auth>, request: Request, next: Next) -> Response {
    gate(&auth, false, request, next, |challenge| challenge).await
}

/// The same check in front of everything under `/v1` but `/v1/health`, known
/// path or not: its 401 has the same challenge and the JSON error
/// `unauthorized` (no body on HEAD, as every `/v1` answer).
pub async fn require_token_v1(State(auth): State<Auth>, request: Request, next: Next) -> Response {
    gate_v1(&auth, false, request, next).await
}

/// The same check, also passing an approver outside `allow`: in front of
/// the config routes and the approvals, which approvers use outside `allow`
/// and before any config is approved.
pub async fn require_token_or_approver_v1(
    State(auth): State<Auth>,
    request: Request,
    next: Next,
) -> Response {
    gate_v1(&auth, true, request, next).await
}

async fn gate_v1(auth: &Auth, approvers: bool, request: Request, next: Next) -> Response {
    gate(auth, approvers, request, next, |challenge| {
        let mut response = crate::rest::refused(
            "unauthorized",
            "a valid Sandcastle access token is required: Authorization: Bearer <token>",
        );
        if let Some(value) = challenge.headers().get(WWW_AUTHENTICATE) {
            response
                .headers_mut()
                .insert(WWW_AUTHENTICATE, value.clone());
        }
        response
    })
    .await
}

async fn gate(
    auth: &Auth,
    approvers: bool,
    mut request: Request,
    next: Next,
    refused: impl FnOnce(Response) -> Response,
) -> Response {
    let account = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .and_then(|token| auth.account(token, approvers));
    match account {
        Some(account) => {
            request.extensions_mut().insert(Account(account));
            next.run(request).await
        }
        None => refused(auth.challenge()),
    }
}

pub(crate) fn oauth_error(status: StatusCode, error: &str, description: &str) -> Response {
    let body = json!({"error": error, "error_description": description});
    (status, [(CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

/// `POST /oauth/token`: RFC 8693 token exchange of a GitHub access token of
/// an allowed account for a token of this instance, or the redemption of a
/// code of the browser flow (`grant_type=authorization_code`).
pub async fn token(
    State(auth): State<Auth>,
    form: Result<Form<Vec<(String, String)>>, FormRejection>,
) -> Response {
    let bad = |description| oauth_error(StatusCode::BAD_REQUEST, "invalid_request", description);
    let Ok(Form(fields)) = form else {
        return bad("the request is not a form (application/x-www-form-urlencoded)");
    };
    // RFC 8707 lets a client send several `resource`s; the code and refresh grants ignore them.
    let code_grant = fields
        .iter()
        .any(|(n, v)| n == "grant_type" && (v == AUTHORIZATION_CODE || v == REFRESH_TOKEN));
    // RFC 6749 §3.2: a parameter sent twice is an invalid request, never last-wins.
    let mut form = HashMap::new();
    for (name, value) in fields {
        if code_grant && name == "resource" {
            continue;
        }
        if form.insert(name, value).is_some() {
            return bad("a parameter is repeated");
        }
    }
    match form.get("grant_type").map(String::as_str) {
        Some(TOKEN_EXCHANGE) => exchange(&auth, &form).await,
        Some(AUTHORIZATION_CODE) => crate::authorize::redeem(&auth, &form),
        Some(REFRESH_TOKEN) => crate::authorize::rotate(&auth, &form),
        None => bad("grant_type is missing"),
        Some(_) => oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "the grants are authorization_code, refresh_token and urn:ietf:params:oauth:grant-type:token-exchange",
        ),
    }
}

/// The answer that issues a token for `account`, with the fields of the grant.
pub(crate) fn issued(auth: &Auth, account: &str, extra: serde_json::Value) -> Response {
    let mut body = json!({
        "access_token": auth.issue(account),
        "token_type": "Bearer",
        "expires_in": LIFETIME,
    });
    if let (Some(body), serde_json::Value::Object(extra)) = (body.as_object_mut(), extra) {
        body.extend(extra);
    }
    (
        [(CACHE_CONTROL, "no-store"), (PRAGMA, "no-cache")],
        Json(body),
    )
        .into_response()
}

async fn exchange(auth: &Auth, form: &HashMap<String, String>) -> Response {
    let bad = |description| oauth_error(StatusCode::BAD_REQUEST, "invalid_request", description);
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
            (auth.ops.say)(&format!(
                "token exchange: GitHub did not tell the account: {e:#}"
            ));
            return oauth_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "temporarily_unavailable",
                "GitHub did not tell the account of the subject_token",
            );
        }
    };
    // A token GitHub refuses and an account with neither role get the same answer.
    let Some(account) = account.filter(|a| auth.allowed(a)) else {
        return bad("the subject_token names no account allowed on this instance");
    };
    issued(auth, &account, json!({"issued_token_type": ACCESS_TOKEN}))
}

/// RFC 9728: the instance is the resource and its own authorization server.
pub async fn protected_resource(State(auth): State<Auth>) -> Json<serde_json::Value> {
    Json(json!({
        "resource": auth.url(),
        "authorization_servers": [auth.url()],
        "bearer_methods_supported": ["header"],
    }))
}

/// RFC 8414: the authorization server's metadata.
///
/// The authorization endpoint of the browser flow (code with PKCE
/// S256 only, for public clients) and the token endpoint with its three
/// grants. No registration endpoint: clients are pre-registered or identified
/// by the URL of their metadata document.
pub async fn authorization_server(State(auth): State<Auth>) -> Json<serde_json::Value> {
    Json(json!({
        "issuer": auth.url(),
        "authorization_endpoint": format!("{}/authorize", auth.url()),
        "token_endpoint": format!("{}/oauth/token", auth.url()),
        "grant_types_supported": [AUTHORIZATION_CODE, REFRESH_TOKEN, TOKEN_EXCHANGE],
        "response_types_supported": ["code"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "client_id_metadata_document_supported": true,
    }))
}
