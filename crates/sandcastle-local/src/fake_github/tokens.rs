//! The installation tokens the App mints, the guard of the `/repos/…` API
//! routes that checks them, and `/_stand/tokens`, the record of both.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json,
    extract::{Request, State},
    http::{Method, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use jsonwebtoken::DecodingKey;
use sandcastle_core::{clock::Clock, staging::rfc3339};
use serde_json::{Value, json};

use super::{
    BOTS, Installation, Repos, USERS, comments::bad_credentials, oauth::Oauth, request::presented,
};

/// How long an installation token lives on GitHub: one hour.
pub const TOKEN_LIFETIME: Duration = Duration::from_hours(1);

/// The App's installation tokens and every `/repos/…` API request, by the
/// token it came with, in memory: a restart forgets them (each token the
/// product held is then unknown, as one GitHub revoked).
pub(super) struct Tokens {
    pub(super) clock: Arc<dyn Clock>,
    /// The App's id, the key its JWTs are verified with, and its tokens'
    /// lifetime; none without an installation.
    pub(super) app: Option<(String, DecodingKey, Duration)>,
    pub(super) repos: Arc<Repos>,
    /// The user tokens the authorization issued, which the API takes too.
    pub(super) oauth: Arc<Oauth>,
    record: Mutex<Record>,
}

/// shortcut: every request is kept as long as the process lives; a stand
/// makes a few per reconciler pass. Keep a window if one runs for weeks.
#[derive(Default)]
struct Record {
    issued: Vec<Issued>,
    /// Requests refused for a token the fake does not know.
    unknown: Vec<Value>,
    /// API requests that came with no token.
    anonymous: Vec<Value>,
}

struct Issued {
    token: String,
    minted: Duration,
    expires: Duration,
    reads: Vec<Value>,
    writes: Vec<Value>,
    refused: Vec<Value>,
}

/// What a request's token is to the fake.
enum Presented {
    None,
    /// A demo account's, a demo bot's or a user token the authorization issued.
    User,
    /// The installation token of that index, valid or expired.
    Valid(usize),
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
            record: Mutex::default(),
        }
    }

    /// A new installation token: its value and its `expires_at`.
    pub(super) fn issue(&self, lifetime: Duration) -> (String, Duration) {
        let token = format!("ghs_{}", super::oauth::random_hex(36));
        let issued_at = Duration::from_secs(self.clock.now().as_secs());
        let expires_at = issued_at + lifetime;
        self.record.lock().unwrap().issued.push(Issued {
            token: token.clone(),
            minted: issued_at,
            expires: expires_at,
            reads: Vec::new(),
            writes: Vec::new(),
            refused: Vec::new(),
        });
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
            return if now < record.issued[i].expires {
                Presented::Valid(i)
            } else {
                Presented::Expired(i)
            };
        }
        drop(record);
        let fixed = USERS.iter().chain(&BOTS).any(|(_, t)| *t == token);
        if fixed || self.oauth.tokens.lock().unwrap().contains_key(token) {
            Presented::User
        } else {
            Presented::Unknown
        }
    }

    /// Records the request `line` answered `status` where `presented` puts
    /// it (a user token's are not recorded).
    fn note(&self, presented: &Presented, write: bool, line: &str, status: u16) {
        let entry = json!({"at": rfc3339(self.clock.now()), "request": line, "status": status});
        let mut record = self.record.lock().unwrap();
        match *presented {
            Presented::User => {}
            Presented::None => record.anonymous.push(entry),
            Presented::Unknown => record.unknown.push(entry),
            Presented::Expired(i) => record.issued[i].refused.push(entry),
            Presented::Valid(i) if write => record.issued[i].writes.push(entry),
            Presented::Valid(i) => record.issued[i].reads.push(entry),
        }
    }
}

/// The guard of every `/repos/…` API route but the App's own installation
/// lookup: a request with an installation token is served while it lives
/// and recorded under it (a read or a write); an expired or unknown token
/// is answered 401 `Bad credentials`, recorded as refused; a request with no
/// token is served, as GitHub serves a public repository, and recorded as
/// anonymous; a user token's requests pass unrecorded.
pub(super) async fn guard(
    State(tokens): State<Arc<Tokens>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    let lookup = path.split('/').count() == 5 && path.ends_with("/installation");
    if !path.starts_with("/repos/") || lookup {
        return next.run(request).await;
    }
    let uri = request.uri();
    let line = format!(
        "{} {}",
        request.method(),
        uri.path_and_query().map_or(path, |p| p.as_str())
    );
    let write = ![Method::GET, Method::HEAD].contains(request.method());
    let has = request.headers().contains_key(header::AUTHORIZATION);
    let presented = tokens.presented(has.then(|| presented(request.headers())));
    let response = match presented {
        Presented::Expired(_) | Presented::Unknown => bad_credentials(),
        _ => next.run(request).await,
    };
    tokens.note(&presented, write, &line, response.status().as_u16());
    response
}

/// `GET /_stand/tokens`: each installation token the fake issued (its
/// non-secret id, a number from 1; its issue and expiry times; the reads and
/// writes made with it and the requests it refused), the requests refused
/// for a token the fake does not know, and the API requests with no token.
pub(super) async fn tokens_page(State(tokens): State<Arc<Tokens>>) -> Response {
    let record = tokens.record.lock().unwrap();
    let issued: Vec<Value> = record
        .issued
        .iter()
        .enumerate()
        .map(|(i, t)| {
            json!({
                "id": i + 1,
                "issued_at": rfc3339(t.minted),
                "expires_at": rfc3339(t.expires),
                "reads": t.reads,
                "writes": t.writes,
                "refused": t.refused,
            })
        })
        .collect();
    let page = json!({
        "tokens": issued,
        "unknown": record.unknown,
        "anonymous": record.anonymous,
    });
    drop(record);
    ([(header::CACHE_CONTROL, "no-store")], Json(page)).into_response()
}
