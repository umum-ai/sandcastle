//! The routes the GitHub App calls as itself, with a JWT: a repository's
//! installation and its installation tokens, of every repository or scoped
//! to some repositories and permissions.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path as UrlPath, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use sandcastle_core::staging::rfc3339;
use serde_json::{Value, json};

use super::{
    request::{Repo, base, not_found, presented},
    tokens::{Scope, Tokens},
};

/// The owner whose repositories are the App's second installation (id 2):
/// the stand's fixture of a config spanning two installations. Every other
/// owner's are the first's (id 1).
///
/// shortcut: GitHub has one installation per account; two are all a walk
/// needs, give each owner its own once one needs more.
pub const SECOND_OWNER: &str = "demo-second";

/// The id of the installation holding the repository `full_name`.
pub(super) fn installation_of(full_name: &str) -> u64 {
    let owner = full_name.split_once('/').map_or("", |(owner, _)| owner);
    if owner.eq_ignore_ascii_case(SECOND_OWNER) {
        2
    } else {
        1
    }
}

/// The longest a JWT may live, as GitHub takes it: its `exp` no more than
/// ten minutes ahead.
const JWT_LIMIT: u64 = 600;

/// What the App's installation may do, as its token answers show it: the
/// App's grant, wider than any one use of Sandcastle's needs.
pub(super) fn permissions() -> Value {
    json!({"contents": "write", "issues": "write", "metadata": "read", "pull_requests": "write", "statuses": "write"})
}

impl Tokens {
    /// Whether the request carries the JWT ([`Self::signed`]) of the stand's
    /// App, the one installed. Else GitHub's 401, or its 404 to an App made
    /// of a manifest, which is installed nowhere.
    ///
    /// shortcut: such an App's delivery log is a 404 too, where GitHub lists
    /// none; answer `[]` once something reads it.
    pub(super) fn verify(&self, headers: &header::HeaderMap) -> Result<(), Response> {
        let app = self.app.as_ref();
        if app.is_some_and(|(id, key, _)| self.signed(headers, id, key)) {
            Ok(())
        } else if self.made_signed(headers) {
            Err(not_found("Not Found"))
        } else {
            Err(undecoded())
        }
    }

    /// Whether the request carries a JWT of the App `id`: RS256 signed by its
    /// `key`, `iss` its id, issued no later than now (a minute's skew) and
    /// expiring after now and within ten minutes, on the fake's clock.
    pub(super) fn signed(&self, headers: &header::HeaderMap, id: &str, key: &DecodingKey) -> bool {
        let mut validation = Validation::new(Algorithm::RS256);
        // the times are checked below, on the fake's clock
        validation.validate_exp = false;
        validation.required_spec_claims.clear();
        let jwt = jsonwebtoken::decode::<Value>(presented(headers), key, &validation);
        let Ok(claims) = jwt.map(|jwt| jwt.claims) else {
            return false;
        };
        let iss = match &claims["iss"] {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let now = self.clock.now().as_secs();
        let (iat, exp) = (claims["iat"].as_u64(), claims["exp"].as_u64());
        let timely = iat.is_some_and(|iat| iat <= now + 60)
            && exp.is_some_and(|exp| exp > now && exp <= now + JWT_LIMIT);
        iss == id && timely
    }
}

/// GitHub's 401 to a request without the JWT of an App it knows.
pub(super) fn undecoded() -> Response {
    let message = "A JSON web token could not be decoded";
    (StatusCode::UNAUTHORIZED, Json(json!({"message": message}))).into_response()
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
    let full_name = format!("{owner}/{repo}");
    if !tokens.repos.by_name.contains_key(&full_name) {
        return not_found("Not Found");
    }
    let id = installation_of(&full_name);
    let app_id = tokens.app.as_ref().map(|(id, _, _)| id.clone());
    let app_id = app_id.unwrap_or_default();
    let base = base(&headers);
    Json(json!({
        "id": id,
        "account": {"login": owner, "id": 99 + id, "type": "Organization"},
        "app_id": app_id.parse::<u64>().map_or(Value::String(app_id), Value::from),
        "app_slug": "sandcastle-stand",
        "target_type": "Organization",
        "repository_selection": "all",
        "access_tokens_url": format!("{base}/app/installations/{id}/access_tokens"),
        "permissions": permissions(),
        "events": ["issue_comment", "pull_request"],
    }))
    .into_response()
}

/// `POST /app/installations/{id}/access_tokens` with the App's JWT: 201 and a
/// new installation token `{token, expires_at, permissions,
/// repository_selection}`, living the installation's token lifetime; 404 for
/// another installation than 1 or 2. The body, optional, restricts it as GitHub
/// documents: `repositories` (names without owner, each that installation's
/// repositories of that name) to those, `"selected"`
/// and listed in `repositories` of the answer; `permissions` (`{name:
/// level}`) to those; 422 for a repository the installation does not hold
/// or a permission past its own, 400 for a body that is not JSON.
pub(super) async fn installation_token(
    State(tokens): State<Arc<Tokens>>,
    headers: header::HeaderMap,
    UrlPath(id): UrlPath<String>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(refused) = tokens.verify(&headers) {
        return refused;
    }
    let Some((_, _, lifetime)) = &tokens.app else {
        return not_found("Not Found");
    };
    let Some(id) = id.parse().ok().filter(|id| [1, 2].contains(id)) else {
        return not_found("Not Found");
    };
    let asked = if body.is_empty() {
        Ok(json!({}))
    } else {
        serde_json::from_slice::<Value>(&body)
    };
    let Ok(asked) = asked else {
        let message = "Problems parsing JSON";
        return (StatusCode::BAD_REQUEST, Json(json!({"message": message}))).into_response();
    };
    let scope = match scope(&tokens, id, &asked) {
        Ok(scope) => scope,
        Err(message) => {
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            return (status, Json(json!({"message": message}))).into_response();
        }
    };
    let mut answer = json!({
        "permissions": scope.as_ref().map_or_else(permissions, |s| s.permissions.clone()),
        "repository_selection": "all",
    });
    if let Some(repos) = scope.as_ref().and_then(|s| s.repositories.as_ref()) {
        let listed = repos.iter().map(|full_name| {
            let name = full_name.split_once('/').map_or("", |(_, name)| name);
            json!({"name": name, "full_name": full_name})
        });
        answer["repository_selection"] = "selected".into();
        answer["repositories"] = listed.collect();
    }
    let (token, expires_at) = tokens.issue(id, *lifetime, scope);
    answer["token"] = token.into();
    answer["expires_at"] = rfc3339(expires_at).into();
    (StatusCode::CREATED, Json(answer)).into_response()
}

/// The scope a mint's body `asked` on the installation `id` restricts its
/// token to (`None`: no restriction), or the message of GitHub's 422: a
/// name is each repository of that name the installation holds, never
/// another installation's.
fn scope(tokens: &Tokens, id: u64, asked: &Value) -> Result<Option<Scope>, &'static str> {
    let unknown = "There is at least one repository that does not exist or is not accessible to the parent installation.";
    let repositories = match &asked["repositories"] {
        Value::Null => None,
        Value::Array(names) => {
            let mut held = Vec::new();
            for name in names {
                let name = name.as_str().ok_or(unknown)?;
                let found = tokens.repos.by_name.keys().filter(|full_name| {
                    let own = full_name.split_once('/').map_or("", |(_, n)| n);
                    own.eq_ignore_ascii_case(name) && installation_of(full_name) == id
                });
                let before = held.len();
                held.extend(found.cloned());
                if held.len() == before {
                    return Err(unknown);
                }
            }
            Some(held)
        }
        _ => return Err(unknown),
    };
    let rank = |level: &Value| ["read", "write", "admin"].iter().position(|l| level == l);
    let own = permissions();
    let permissions = match &asked["permissions"] {
        Value::Null => own,
        Value::Object(asked) => {
            for (name, level) in asked {
                if rank(level).is_none() || rank(level) > rank(&own[name]) {
                    return Err("The permissions requested are not granted to this installation.");
                }
            }
            Value::Object(asked.clone())
        }
        _ => return Err("The permissions requested are not granted to this installation."),
    };
    let restricted = !(asked["repositories"].is_null() && asked["permissions"].is_null());
    Ok(restricted.then_some(Scope {
        repositories,
        permissions,
    }))
}
