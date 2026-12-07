//! The routes the GitHub App calls as itself, with a JWT: a repository's
//! installation and its installation tokens.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path as UrlPath, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use jsonwebtoken::{Algorithm, Validation};
use sandcastle_core::staging::rfc3339;
use serde_json::{Value, json};

use super::{
    request::{Repo, base, not_found, presented},
    tokens::Tokens,
};

/// The one installation's id: the App is installed on every repository the
/// fake serves. shortcut: GitHub has one installation per account; give
/// each owner its own once a walk needs two.
const INSTALLATION_ID: u64 = 1;

/// The longest a JWT may live, as GitHub takes it: its `exp` no more than
/// ten minutes ahead.
const JWT_LIMIT: u64 = 600;

/// What the App's installation may do, as its token answers show it.
fn permissions() -> Value {
    json!({"contents": "read", "issues": "write", "metadata": "read", "pull_requests": "read"})
}

impl Tokens {
    /// Whether the request carries the App's JWT: RS256 signed by the App's
    /// key, `iss` its id, issued no later than now (a minute's skew) and
    /// expiring after now and within ten minutes, on the fake's clock. Else
    /// GitHub's 401.
    pub(super) fn verify(&self, headers: &header::HeaderMap) -> Result<(), Response> {
        let refused = || {
            let message = "A JSON web token could not be decoded";
            (StatusCode::UNAUTHORIZED, Json(json!({"message": message}))).into_response()
        };
        let (id, key, _) = self.app.as_ref().ok_or_else(refused)?;
        let mut validation = Validation::new(Algorithm::RS256);
        // the times are checked below, on the fake's clock
        validation.validate_exp = false;
        validation.required_spec_claims.clear();
        let jwt = jsonwebtoken::decode::<Value>(presented(headers), key, &validation);
        let claims = jwt.map_err(|_| refused())?.claims;
        let iss = match &claims["iss"] {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let now = self.clock.now().as_secs();
        let (iat, exp) = (claims["iat"].as_u64(), claims["exp"].as_u64());
        let timely = iat.is_some_and(|iat| iat <= now + 60)
            && exp.is_some_and(|exp| exp > now && exp <= now + JWT_LIMIT);
        if iss == *id && timely {
            Ok(())
        } else {
            Err(refused())
        }
    }
}

/// `GET /repos/{owner}/{repo}/installation` with the App's JWT: the
/// installation as GitHub shapes it; 404 for a repository the fake does not
/// serve.
pub(super) async fn repo_installation(
    State(tokens): State<Arc<Tokens>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo)): Repo,
) -> Response {
    if let Err(refused) = tokens.verify(&headers) {
        return refused;
    }
    if !tokens
        .repos
        .by_name
        .contains_key(&format!("{owner}/{repo}"))
    {
        return not_found("Not Found");
    }
    let app_id = tokens.app.as_ref().map(|(id, _, _)| id.clone());
    let app_id = app_id.unwrap_or_default();
    let base = base(&headers);
    Json(json!({
        "id": INSTALLATION_ID,
        "account": {"login": owner, "id": 100, "type": "Organization"},
        "app_id": app_id.parse::<u64>().map_or(Value::String(app_id), Value::from),
        "app_slug": "sandcastle-stand",
        "target_type": "Organization",
        "repository_selection": "all",
        "access_tokens_url": format!("{base}/app/installations/{INSTALLATION_ID}/access_tokens"),
        "permissions": permissions(),
        "events": ["issue_comment"],
    }))
    .into_response()
}

/// `POST /app/installations/{id}/access_tokens` with the App's JWT: 201 and a
/// new installation token `{token, expires_at, permissions,
/// repository_selection}`, living the installation's token lifetime; 404 for
/// another installation.
pub(super) async fn installation_token(
    State(tokens): State<Arc<Tokens>>,
    headers: header::HeaderMap,
    UrlPath(id): UrlPath<String>,
) -> Response {
    if let Err(refused) = tokens.verify(&headers) {
        return refused;
    }
    let Some((_, _, lifetime)) = &tokens.app else {
        return not_found("Not Found");
    };
    if id != INSTALLATION_ID.to_string() {
        return not_found("Not Found");
    }
    let (token, expires_at) = tokens.issue(*lifetime);
    let body = json!({
        "token": token,
        "expires_at": rfc3339(expires_at),
        "permissions": permissions(),
        "repository_selection": "all",
    });
    (StatusCode::CREATED, Json(body)).into_response()
}
