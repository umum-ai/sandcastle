//! The in-process double of the Google APIs this crate calls (PRD §13).
//!
//! Scripted from their documentation, it does nothing they do not: the
//! metadata server's token of the default identity, Google's OAuth token
//! endpoint exchanging a refresh token (`/token`), and Cloud Storage's
//! JSON API on objects (media download with `x-goog-generation`, media
//! upload, delete, list by prefix in pages) with `ifGenerationMatch`. Its
//! generations are as Cloud Storage's: nonzero, unique per object name over
//! time and in no order a client may rely on (they are not 1, 2, …).
//! Every Cloud Storage call needs a token the double's metadata server
//! issued, or one given to [`Google::accept`]; a token given to
//! [`Google::accept_as`] is an identity's, which the APIs that record their
//! caller name.
//!
//! Each API is a module: its routes, and its state as a field of [`Google`].

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::json;

use crate::credentials::TOKEN_PATH;

/// How long the metadata server's tokens live, as `expires_in` says.
pub const TOKEN_SECONDS: u64 = 3599;

pub mod artifacts;
pub mod build;
pub mod faults;
pub mod iam;
pub mod logging;
pub mod run;
pub mod secrets;
pub mod services;
pub mod storage;

pub struct Google {
    state: Mutex<Inner>,
    /// Cloud Run's jobs and their executions.
    pub run: run::Runs,
    /// Cloud Run's services.
    pub services: services::Services,
    /// Cloud Logging's entries.
    pub logging: logging::Logging,
    /// Cloud Build's builds.
    pub build: build::Builds,
    /// Artifact Registry's images, where the builds push theirs.
    pub artifacts: Arc<artifacts::Artifacts>,
    /// Secret Manager's secrets.
    pub secrets: secrets::Secrets,
    /// IAM Credentials' minted tokens.
    pub iam: iam::Iam,
    /// What the requests of a presence check meet, and which came.
    pub faults: faults::Faults,
}

impl Default for Google {
    fn default() -> Self {
        let artifacts = Arc::new(artifacts::Artifacts::default());
        Self {
            state: Mutex::default(),
            run: run::Runs::default(),
            services: services::Services::default(),
            logging: logging::Logging::default(),
            build: build::Builds::new(artifacts.clone()),
            artifacts,
            secrets: secrets::Secrets::default(),
            iam: iam::Iam::default(),
            faults: faults::Faults::default(),
        }
    }
}

#[derive(Default)]
struct Inner {
    /// The buckets made, beside those holding an object.
    buckets: BTreeSet<String>,
    /// The bucket that is an instance's Store ([`Google::store`]).
    store: Option<String>,
    /// Each object by bucket and name: its generation and bytes.
    objects: BTreeMap<(String, String), (u64, Vec<u8>)>,
    /// Counts the generations handed out, scrambled into each.
    written: u64,
    tokens: BTreeSet<String>,
    /// The identity (an email) of each token given to [`Google::accept_as`].
    identities: BTreeMap<String, String>,
    /// The tokens the metadata server and the token endpoint issued.
    issued: u64,
    /// The refresh tokens the token endpoint takes.
    refresh: BTreeSet<String>,
    /// The largest page a list answers (else Cloud Storage's 1000).
    page: Option<usize>,
    /// Every call of Cloud Storage's objects, in order.
    calls: Vec<storage::StorageCall>,
    /// The bytes an object is replaced with once its own were read.
    replaced: BTreeMap<(String, String), Vec<u8>>,
    /// The permissions each identity holds on each bucket, by (bucket,
    /// identity): what `buckets.testIamPermissions` answers its caller.
    grants: BTreeMap<(String, String), BTreeSet<String>>,
    /// The buckets whose `testIamPermissions` gets no answer (503).
    silent: BTreeSet<String>,
    /// The buckets whose `testIamPermissions` is held: no response at all.
    held: BTreeSet<String>,
}

type Shared = State<Arc<Google>>;

fn error(status: StatusCode, message: &str) -> Response {
    let body = json!({"error": {"code": status.as_u16(), "message": message}});
    (status, Json(body)).into_response()
}

impl Google {
    /// Takes `token` as a valid access token.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn accept(&self, token: &str) {
        self.state.lock().unwrap().tokens.insert(token.into());
    }

    /// Takes `token` as a valid access token of the identity `email`.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn accept_as(&self, token: &str, email: &str) {
        let mut state = self.state.lock().unwrap();
        state.tokens.insert(token.into());
        state.identities.insert(token.into(), email.into());
    }

    /// Takes `token` as a valid refresh token at the token endpoint.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn refresh_token(&self, token: &str) {
        self.state.lock().unwrap().refresh.insert(token.into());
    }

    /// Lists at most `page` objects per answer.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn page(&self, page: usize) {
        self.state.lock().unwrap().page = Some(page);
    }

    /// How many tokens the metadata server issued.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn issued(&self) -> u64 {
        self.state.lock().unwrap().issued
    }

    /// The names of the objects of `bucket`, sorted.
    ///
    /// # Panics
    ///
    /// When the lock on the double's state is poisoned.
    pub fn names(&self, bucket: &str) -> Vec<String> {
        let state = self.state.lock().unwrap();
        let keys = state.objects.keys().filter(|(b, _)| b == bucket);
        let names = keys.map(|(_, name)| name.clone()).collect();
        drop(state);
        names
    }

    /// The double's routes.
    pub fn router(self: Arc<Self>) -> Router {
        Router::new()
            .route(TOKEN_PATH, get(token))
            .route("/token", post(refresh))
            .merge(storage::routes())
            .merge(run::routes())
            .merge(services::routes())
            .merge(logging::routes())
            .merge(build::routes())
            .merge(artifacts::routes())
            .merge(secrets::routes())
            .merge(iam::routes())
            .with_state(self)
    }

    /// Serves the double on a port of the loopback address and gives its base
    /// URL; it runs until the runtime ends.
    ///
    /// # Panics
    ///
    /// When no port can be bound.
    pub async fn serve(self: Arc<Self>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = self.router();
        tokio::spawn(async move { axum::serve(listener, router).await });
        url
    }

    fn authorized(&self, headers: &HeaderMap) -> bool {
        let token = headers.get("authorization").and_then(|h| h.to_str().ok());
        let token = token.and_then(|h| h.strip_prefix("Bearer "));
        token.is_some_and(|t| self.takes(t))
    }

    /// The caller of a request with `headers`, if its token is taken: the
    /// identity given to [`Google::accept_as`], else the token itself.
    fn caller(&self, headers: &HeaderMap) -> Option<String> {
        let token = headers.get("authorization").and_then(|h| h.to_str().ok());
        let token = token.and_then(|h| h.strip_prefix("Bearer "))?;
        let state = self.state.lock().unwrap();
        let identity = state.identities.get(token).cloned();
        let known = state.tokens.contains(token);
        drop(state);
        known.then(|| identity.unwrap_or_else(|| token.to_owned()))
    }

    /// Whether `token` is an access token the double issued or accepts.
    fn takes(&self, token: &str) -> bool {
        self.state.lock().unwrap().tokens.contains(token)
    }
}

async fn token(State(google): Shared, headers: HeaderMap) -> Response {
    if let Some(met) = google.faults.answer(faults::Asked::GoogleToken).await {
        return met;
    }
    if headers.get("metadata-flavor").and_then(|h| h.to_str().ok()) != Some("Google") {
        return error(
            StatusCode::FORBIDDEN,
            "Missing Metadata-Flavor:Google header",
        );
    }
    let mut state = google.state.lock().unwrap();
    state.issued += 1;
    let token = format!("ya29.double-{}", state.issued);
    state.tokens.insert(token.clone());
    drop(state);
    let body = json!({"access_token": token, "expires_in": TOKEN_SECONDS, "token_type": "Bearer"});
    Json(body).into_response()
}

/// Google's OAuth token endpoint: a form of `grant_type=refresh_token`, the
/// client's id and secret and a refresh token it takes gets an access token;
/// else 400 `invalid_grant`.
async fn refresh(State(google): Shared, body: String) -> Response {
    let form: BTreeMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    let field = |name: &str| form.get(name).filter(|v| !v.is_empty());
    let mut state = google.state.lock().unwrap();
    let valid = field("grant_type").is_some_and(|g| g == "refresh_token")
        && field("client_id").is_some()
        && field("client_secret").is_some()
        && field("refresh_token").is_some_and(|t| state.refresh.contains(t));
    if !valid {
        drop(state);
        let body = json!({"error": "invalid_grant", "error_description": "Bad Request"});
        return (StatusCode::BAD_REQUEST, Json(body)).into_response();
    }
    state.issued += 1;
    let token = format!("ya29.user-{}", state.issued);
    state.tokens.insert(token.clone());
    drop(state);
    let body = json!({"access_token": token, "expires_in": TOKEN_SECONDS, "token_type": "Bearer"});
    Json(body).into_response()
}
