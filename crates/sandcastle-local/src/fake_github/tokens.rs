//! The installation tokens the App mints, the guard of the API routes that
//! checks them (and refuses the API reads while the stand's switch says
//! so, and a scoped token's requests past its scope), and `/_stand/tokens`,
//! the record of both.

use std::{
    fmt::Write as _,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::{
    Json,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use jsonwebtoken::DecodingKey;
use sandcastle_core::{clock::Clock, staging::rfc3339};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Installation, Repos,
    app::permissions as installation_permissions,
    comments::{bad_credentials, unavailable},
    escape,
    manifest::Made,
    oauth::Oauth,
    page::page,
    request::{not_found, presented, wants_json},
};

/// How long an installation token lives on GitHub: one hour.
pub const TOKEN_LIFETIME: Duration = Duration::from_hours(1);

/// The App's installation tokens and every `/repos/…` API request, by the
/// token it came with, in memory: a restart forgets them (each token the
/// product held is then unknown, as one GitHub revoked), unless the fake
/// keeps them in its kept state (`persist`).
pub(super) struct Tokens {
    pub(super) clock: Arc<dyn Clock>,
    /// The App's id, the key its JWTs are verified with, and its tokens'
    /// lifetime; none without an installation.
    pub(super) app: Option<(String, DecodingKey, Duration)>,
    pub(super) repos: Arc<Repos>,
    /// The user tokens the authorization issued, which the API takes too.
    pub(super) oauth: Arc<Oauth>,
    /// Whether the API reads are refused (503): the stand's switch.
    pub(super) reads_refused: AtomicBool,
    pub(super) record: Mutex<Record>,
    /// The Apps made of a manifest, beside `app`.
    pub(super) made: Mutex<Vec<Made>>,
}

/// shortcut: every request is kept as long as the process lives; a stand
/// makes a few per reconciler pass. Keep a window if one runs for weeks.
#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Record {
    pub(super) issued: Vec<Issued>,
    /// The next execution's token minted (limited to repositories,
    /// `contents: read` alone) is revoked as it is issued
    /// (`/_stand/tokens/revoke-next`).
    pub(super) revoke_next: bool,
    /// Requests refused for a token the fake does not know.
    unknown: Vec<Value>,
    /// API requests that came with no token.
    anonymous: Vec<Value>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Issued {
    token: String,
    /// The installation it was minted on.
    installation: u64,
    minted: Duration,
    expires: Duration,
    scope: Option<Scope>,
    /// Revoked (`/_stand/tokens/…`): refused 401 from then on, as expired.
    pub(super) revoked: bool,
    /// The distinct `owner/repo` of the reads it was served.
    repos_read: Vec<String>,
    reads: Vec<Value>,
    writes: Vec<Value>,
    refused: Vec<Value>,
}

/// What a token minted with `repositories` or `permissions` may do.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Scope {
    /// The `owner/repo` it reads; `None`: every repository of the installation.
    pub(super) repositories: Option<Vec<String>>,
    pub(super) permissions: Value,
}

impl Scope {
    /// GitHub's refusal of a request past this scope: 404 `Not Found` for a
    /// repository outside it (GitHub hides what a token cannot see), 403
    /// `Resource not accessible by integration` for a write its permissions
    /// do not cover ([`grants`](super::grants)). A read they do not cover
    /// is served, as GitHub serves a public repository's to anyone, and
    /// recorded as not covered.
    fn refusal(&self, repo: &str, write: bool, covered: bool) -> Option<Response> {
        let outside = self
            .repositories
            .as_ref()
            .is_some_and(|repos| !repos.iter().any(|r| r.eq_ignore_ascii_case(repo)));
        if outside {
            Some(not_found("Not Found"))
        } else if write && !covered {
            let message = "Resource not accessible by integration";
            Some((StatusCode::FORBIDDEN, Json(json!({"message": message}))).into_response())
        } else {
            None
        }
    }

    /// Whether this token is an execution's: limited to repositories, its
    /// permissions `contents: read` alone.
    fn execution(&self) -> bool {
        self.repositories.is_some() && self.permissions == json!({"contents": "read"})
    }

    fn json(&self) -> Value {
        json!({"repositories": self.repositories, "permissions": self.permissions})
    }
}

/// What a request's token is to the fake.
enum Presented {
    None,
    /// A demo account's, a demo bot's or a user token the authorization issued.
    User,
    /// The installation token of that index, valid or expired.
    Valid(usize),
    /// A valid one, presented past its scope.
    Denied(usize),
    /// One expired or revoked.
    Expired(usize),
    Unknown,
}

impl Tokens {
    pub(super) fn new(
        clock: Arc<dyn Clock>,
        installation: Option<&Installation>,
        repos: Arc<Repos>,
        oauth: Arc<Oauth>,
    ) -> Self {
        let app = installation.map(|i| {
            let key = DecodingKey::from_rsa_pem(i.public_key.as_bytes())
                .expect("the App's public key, as SubjectPublicKeyInfo PEM");
            (i.app_id.clone(), key, i.token_lifetime)
        });
        Self {
            clock,
            app,
            repos,
            oauth,
            reads_refused: AtomicBool::new(false),
            record: Mutex::default(),
            made: Mutex::default(),
        }
    }

    pub(super) fn reads_refused(&self) -> bool {
        self.reads_refused.load(Ordering::SeqCst)
    }

    /// A new installation token of `installation`, restricted to `scope` if
    /// any: its value and its `expires_at`. An execution's (limited to
    /// repositories, its permissions `contents: read` alone) is revoked as
    /// it is issued while the record is armed to, which this disarms.
    pub(super) fn issue(
        &self,
        installation: u64,
        lifetime: Duration,
        scope: Option<Scope>,
    ) -> (String, Duration) {
        let token = format!("ghs_{}", super::oauth::random_hex(36));
        let issued_at = Duration::from_secs(self.clock.now().as_secs());
        let expires_at = issued_at + lifetime;
        let mut record = self.record.lock().unwrap();
        let revoked =
            scope.as_ref().is_some_and(Scope::execution) && std::mem::take(&mut record.revoke_next);
        record.issued.push(Issued {
            token: token.clone(),
            installation,
            minted: issued_at,
            expires: expires_at,
            scope,
            revoked,
            repos_read: Vec::new(),
            reads: Vec::new(),
            writes: Vec::new(),
            refused: Vec::new(),
        });
        drop(record);
        (token, expires_at)
    }

    /// Whether `token` is an installation token that has not expired.
    pub(super) fn valid(&self, token: &str) -> bool {
        matches!(self.presented(Some(token)), Presented::Valid(_))
    }

    fn presented(&self, token: Option<&str>) -> Presented {
        let Some(token) = token else {
            return Presented::None;
        };
        let now = self.clock.now();
        let record = self.record.lock().unwrap();
        if let Some(i) = record.issued.iter().position(|t| t.token == token) {
            let issued = &record.issued[i];
            return if now < issued.expires && !issued.revoked {
                Presented::Valid(i)
            } else {
                Presented::Expired(i)
            };
        }
        drop(record);
        let demo = self.oauth.login_of(token).is_some();
        if demo || self.oauth.tokens.lock().unwrap().contains_key(token) {
            Presented::User
        } else {
            Presented::Unknown
        }
    }

    /// Whether the token `presented` may do `method` on `path` (of `repo`):
    /// its permissions cover it (an unrestricted token's are the
    /// installation's), and the refusal of a request past its scope.
    fn judge(
        &self,
        presented: &Presented,
        repo: &str,
        method: &Method,
        path: &str,
    ) -> (bool, Option<Response>) {
        let Presented::Valid(i) = *presented else {
            return (true, None);
        };
        let write = ![Method::GET, Method::HEAD].contains(method);
        let scope = self.record.lock().unwrap().issued[i].scope.clone();
        let scope = scope.as_ref();
        let permissions = scope.map_or_else(installation_permissions, |s| s.permissions.clone());
        let covered = super::grants::covers(&permissions, method, path);
        let refusal = scope.and_then(|s| s.refusal(repo, write, covered));
        (covered, refusal)
    }

    /// Whether `token`, a live installation token, may `POST` to `route` of
    /// `repo` (`git/commits`: its contents); `None` for any other token.
    pub(super) fn may_write(&self, token: &str, repo: &str, route: &str) -> Option<bool> {
        let presented = self.presented(Some(token));
        let Presented::Valid(_) = presented else {
            return None;
        };
        let path = format!("/repos/{repo}/{route}");
        let (covered, refusal) = self.judge(&presented, repo, &Method::POST, &path);
        Some(covered && refusal.is_none())
    }

    /// The index of the installation token `token` among those issued
    /// (`/_stand/tokens` numbers it one more), whether it lives or not.
    pub(super) fn index_of(&self, token: &str) -> Option<usize> {
        let record = self.record.lock().unwrap();
        record.issued.iter().position(|t| t.token == token)
    }

    /// Records the request `line` (to `repo`) answered `status` where
    /// `presented` puts it (a user token's are not recorded), and whether
    /// the token's permissions cover it.
    fn note(
        &self,
        presented: &Presented,
        (write, covered): (bool, bool),
        line: &str,
        repo: &str,
        status: u16,
    ) {
        let at = rfc3339(self.clock.now());
        let entry = json!({"at": at, "request": line, "status": status, "covered": covered});
        let mut record = self.record.lock().unwrap();
        match *presented {
            Presented::User => {}
            Presented::None => record.anonymous.push(entry),
            Presented::Unknown => record.unknown.push(entry),
            Presented::Expired(i) | Presented::Denied(i) => record.issued[i].refused.push(entry),
            Presented::Valid(i) if write => record.issued[i].writes.push(entry),
            Presented::Valid(i) => {
                let issued = &mut record.issued[i];
                if status < 400
                    && !issued
                        .repos_read
                        .iter()
                        .any(|r| r.eq_ignore_ascii_case(repo))
                {
                    issued.repos_read.push(repo.to_owned());
                }
                issued.reads.push(entry);
            }
        }
        drop(record);
    }
}

/// Whether the request is an API read the stand's switch refuses: a `GET`
/// of the `/repos/…` API but the App's installation lookup, `GET /user`, or
/// the code exchange of the user authorization.
fn api_read(method: &Method, path: &str, lookup: bool) -> bool {
    let get = [Method::GET, Method::HEAD].contains(method);
    (get && path.starts_with("/repos/") && !lookup)
        || (get && path == "/user")
        || (method == Method::POST && path == "/login/oauth/access_token")
}

/// The guard of the API routes. While the API reads are refused, each is
/// answered 503 (one with a token the fake refuses is still 401). Every
/// `/repos/…` API route but the App's own installation lookup: a request
/// with an installation token is served while it lives and recorded under
/// it (a read or a write), but one past a scoped token's scope (404 outside
/// its repositories, 403 a write), recorded as refused; an expired or
/// unknown token is answered 401 `Bad credentials`, recorded as refused; a
/// request with no token is
/// served, as GitHub serves a public repository, and recorded as anonymous;
/// a user token's requests pass unrecorded.
pub(super) async fn guard(
    State(tokens): State<Arc<Tokens>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    let lookup = path.split('/').count() == 5 && path.ends_with("/installation");
    let refused = tokens.reads_refused() && api_read(request.method(), path, lookup);
    if !path.starts_with("/repos/") || lookup {
        return if refused {
            unavailable()
        } else {
            next.run(request).await
        };
    }
    let uri = request.uri();
    let line = format!(
        "{} {}",
        request.method(),
        uri.path_and_query().map_or(path, |p| p.as_str())
    );
    let write = ![Method::GET, Method::HEAD].contains(request.method());
    let has = request.headers().contains_key(header::AUTHORIZATION);
    let mut presented = tokens.presented(has.then(|| presented(request.headers())));
    let repo = path
        .split('/')
        .skip(2)
        .take(2)
        .collect::<Vec<_>>()
        .join("/");
    let (covered, past_scope) = tokens.judge(&presented, &repo, request.method(), path);
    if let (Presented::Valid(i), Some(_)) = (&presented, &past_scope) {
        presented = Presented::Denied(*i);
    }
    let response = match (&presented, past_scope) {
        (Presented::Expired(_) | Presented::Unknown, _) => bad_credentials(),
        _ if refused => unavailable(),
        (_, Some(refusal)) => refusal,
        _ => next.run(request).await,
    };
    let status = response.status().as_u16();
    tokens.note(&presented, (write, covered), &line, &repo, status);
    response
}

/// `GET /_stand/tokens`: each installation token the fake issued (its
/// non-secret id, a number from 1; its issue and expiry times; its scope,
/// `null` or `{repositories, permissions}`; the distinct `owner/repo` it was
/// served reads of; the reads and writes made with it and the requests it
/// refused), the requests refused
/// for a token the fake does not know, and the API requests with no token:
/// a page, or JSON with `Accept: application/json`.
pub(super) async fn tokens_page(
    State(tokens): State<Arc<Tokens>>,
    headers: header::HeaderMap,
) -> Response {
    let record = tokens.record.lock().unwrap();
    let issued: Vec<Value> = record
        .issued
        .iter()
        .enumerate()
        .map(|(i, t)| {
            json!({
                "id": i + 1,
                "installation": t.installation,
                "revoked": t.revoked,
                "issued_at": rfc3339(t.minted),
                "expires_at": rfc3339(t.expires),
                "scope": t.scope.as_ref().map(Scope::json),
                "permissions": t.scope.as_ref().map_or_else(installation_permissions, |s| s.permissions.clone()),
                "repos_read": t.repos_read,
                "reads": t.reads,
                "writes": t.writes,
                "refused": t.refused,
            })
        })
        .collect();
    let json = json!({
        "revoke_next": record.revoke_next,
        "tokens": issued,
        "unknown": record.unknown,
        "anonymous": record.anonymous,
    });
    drop(record);
    if wants_json(&headers) {
        return ([(header::CACHE_CONTROL, "no-store")], Json(json)).into_response();
    }
    html(&json)
}

/// The page of `/_stand/tokens`, of its JSON `json`.
fn html(json: &Value) -> Response {
    let list = |title: &str, requests: &Value| {
        let items = requests.as_array().into_iter().flatten();
        let items = items.fold(String::new(), |mut out, r| {
            let line = r["request"].as_str().unwrap_or_default();
            let _ = write!(
                out,
                "<li>{} {} {}</li>",
                r["at"].as_str().unwrap_or_default(),
                r["status"],
                escape(line)
            );
            out
        });
        format!("<h3>{title}</h3><ol>{items}</ol>")
    };
    let names = |list: &Value| {
        let names = list.as_array().into_iter().flatten();
        names
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let armed = if json["revoke_next"] == true {
        "armed: the next execution's token minted is revoked as it is issued"
    } else {
        "not armed"
    };
    let mut body = format!("<p class=\"revoke-next\">Revocation: {armed}</p>");
    for t in json["tokens"].as_array().into_iter().flatten() {
        let scope = &t["scope"];
        let scope = if scope.is_null() {
            "the installation's".to_owned()
        } else {
            let permissions = scope["permissions"].as_object().into_iter().flatten();
            let permissions = permissions
                .map(|(name, level)| format!("{name}: {}", level.as_str().unwrap_or_default()));
            let repositories = match names(&scope["repositories"]) {
                _ if scope["repositories"].is_null() => "all".to_owned(),
                listed => listed,
            };
            format!(
                "repositories {repositories}; permissions {}",
                permissions.collect::<Vec<_>>().join(", ")
            )
        };
        let _ = write!(
            body,
            "<h2 class=\"token\">Token {}: installation {}, issued {}, expires {}{}</h2>\
             <p class=\"scope\">Scope: {}</p>\
             <p class=\"repos-read\">Repositories read: {}</p>{}{}{}",
            t["id"],
            t["installation"],
            t["issued_at"].as_str().unwrap_or_default(),
            t["expires_at"].as_str().unwrap_or_default(),
            if t["revoked"] == true {
                ", revoked"
            } else {
                ""
            },
            escape(&scope),
            escape(&names(&t["repos_read"])),
            list("Reads", &t["reads"]),
            list("Writes", &t["writes"]),
            list("Refused", &t["refused"]),
        );
    }
    body.push_str(&list(
        "Refused for a token the fake does not know",
        &json["unknown"],
    ));
    body.push_str(&list("With no token", &json["anonymous"]));
    page(StatusCode::OK, "The App's installation tokens", &body)
}
