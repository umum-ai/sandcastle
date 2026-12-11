//! GitHub's App manifest flow, beside the stand's own App.
//!
//! - `POST /settings/apps/new` and `/organizations/{org}/settings/apps/new`
//!   (form field `manifest`, query `state`) show the creation page, whose
//!   name the human may change; 422 naming what is wrong for a manifest
//!   without `url`, `hook_attributes.url` or `redirect_url`
//! - `POST /settings/apps` (and the organisation's) is that page's
//!   confirmation: the App is made, its slug of its name (422 for one
//!   taken), and the browser sent to `redirect_url` with a code and the state
//! - `POST /app-manifests/{code}/conversions` → 201 with the App and its
//!   `client_secret`, `webhook_secret` and `pem` (PKCS#1, as GitHub's), once
//!   within an hour; 404 for any other code
//! - `GET /app` with the App's JWT → the App; 401 without
//! - `GET /settings/apps` (and the organisation's) lists the owner's Apps,
//!   each with a button that deletes it; `GET /apps/{slug}/installations/new` says that the fake installs none
//!
//! An App made here is installed nowhere, signs nobody in and is delivered
//! nothing: the stand's own App serves all that.

use std::{fmt::Write as _, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{Form, OptionalFromRequestParts, Path as UrlPath, Query, State},
    http::{StatusCode, header, request::Parts},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use jsonwebtoken::DecodingKey;
use sandcastle_core::staging::rfc3339;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    BOT_LOGIN,
    app::undecoded,
    escape,
    oauth::random_hex,
    page::page,
    request::{Params, base, not_found},
    tokens::Tokens,
};
use crate::secrets::{app_key_pair, pem};

/// How long a code lives, as GitHub's.
const CODE_LIFETIME: Duration = Duration::from_hours(1);

/// The id before the first App's, past any the stand's own has.
const FIRST_ID: u64 = 1_000_000;

/// An App made of a manifest.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Made {
    id: u64,
    name: String,
    slug: String,
    /// The organisation that owns it (`None`: a personal account).
    org: Option<String>,
    manifest: Value,
    created: Duration,
    client_id: String,
    /// The code its conversion takes, until it is used.
    code: Option<String>,
    /// The public key of the pair the conversion gave (PEM).
    public_key: Option<String>,
}

impl Made {
    /// The App as GitHub shapes it, without its secrets.
    fn json(&self, base: &str) -> Value {
        let mut permissions = self.manifest["default_permissions"].clone();
        if permissions.is_null() {
            permissions = json!({});
        }
        permissions["metadata"] = "read".into();
        let events = &self.manifest["default_events"];
        let owner = self.org.as_deref().unwrap_or("demo-agent");
        json!({
            "id": self.id,
            "node_id": format!("A_{}", self.id),
            "slug": self.slug,
            "client_id": self.client_id,
            "owner": {"login": owner, "type": if self.org.is_some() { "Organization" } else { "User" }},
            "name": self.name,
            "description": null,
            "external_url": self.manifest["url"],
            "html_url": format!("{base}/apps/{}", self.slug),
            "created_at": rfc3339(self.created),
            "updated_at": rfc3339(self.created),
            "permissions": permissions,
            "events": if events.is_null() { json!([]) } else { events.clone() },
        })
    }
}

/// The `{org}` of a route that has one.
struct Org(Option<String>);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Org {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let org =
            <UrlPath<String> as OptionalFromRequestParts<S>>::from_request_parts(parts, state);
        Ok(Self(org.await.ok().flatten().map(|UrlPath(org)| org)))
    }
}

/// The flow's routes.
pub(super) fn routes() -> Router<Arc<Tokens>> {
    let mut router = Router::new();
    for owner in ["", "/organizations/{org}"] {
        router = router
            .route(&format!("{owner}/settings/apps/new"), post(creation_page))
            .route(&format!("{owner}/settings/apps"), get(listed).post(create))
            .route(&format!("{owner}/settings/apps/delete"), post(delete));
    }
    router
        .route("/app-manifests/{code}/conversions", post(convert))
        .route("/app", get(app))
        .route("/apps/{slug}/installations/new", get(install_page))
}

/// Where the Apps of `org` (a personal account's without) are.
fn apps_of(org: Option<&str>) -> String {
    org.map_or_else(
        || "/settings/apps".to_owned(),
        |org| format!("/organizations/{org}/settings/apps"),
    )
}

fn refused(why: &str) -> Response {
    let body = format!("<p id=\"error\">{}</p>", escape(why));
    let title = "Invalid GitHub App configuration";
    page(StatusCode::UNPROCESSABLE_ENTITY, title, &body)
}

/// The form's manifest, or the page GitHub answers one it does not take.
fn manifest(form: &Params) -> Result<Value, Response> {
    let given = form.get("manifest").map_or("", String::as_str);
    let Ok(manifest) = serde_json::from_str::<Value>(given) else {
        return Err(refused("The manifest is no JSON."));
    };
    for field in ["/url", "/hook_attributes/url", "/redirect_url"] {
        let url = manifest.pointer(field).and_then(Value::as_str);
        if url.and_then(|url| reqwest::Url::parse(url).ok()).is_none() {
            let name = field[1..].replace('/', ".");
            return Err(refused(&format!("Error: \"{name}\" wasn't supplied.")));
        }
    }
    Ok(manifest)
}

/// The creation page of the form's manifest: what the App asks, its name to
/// change, and the confirmation.
async fn creation_page(
    Org(org): Org,
    Query(query): Query<Params>,
    Form(form): Form<Params>,
) -> Response {
    let manifest = match manifest(&form) {
        Ok(manifest) => manifest,
        Err(refused) => return refused,
    };
    let body = format!(
        "<p>The App asks: <code id=\"permissions\">{}</code>, the events <code id=\"events\">{}</code>.</p>\
         <form method=\"post\" action=\"{}\">\
         <input type=\"hidden\" name=\"manifest\" value=\"{}\">\
         <input type=\"hidden\" name=\"state\" value=\"{}\">\
         <label>GitHub App name <input name=\"name\" value=\"{}\"></label>\
         <button>Create GitHub App</button></form>",
        escape(&manifest["default_permissions"].to_string()),
        escape(&manifest["default_events"].to_string()),
        escape(&apps_of(org.as_deref())),
        escape(&manifest.to_string()),
        escape(query.get("state").map_or("", String::as_str)),
        escape(manifest["name"].as_str().unwrap_or_default()),
    );
    page(StatusCode::OK, "Create GitHub App", &body)
}

/// The slug GitHub makes of `name`: its letters and digits in lower case,
/// one `-` for what is between them.
fn slug_of(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    let words: Vec<_> = (name.split(|c: char| !c.is_ascii_alphanumeric()))
        .filter(|word| !word.is_empty())
        .collect();
    words.join("-")
}

/// The human's confirmation: the App made, and the browser sent back.
async fn create(
    State(tokens): State<Arc<Tokens>>,
    Org(org): Org,
    Form(form): Form<Params>,
) -> Response {
    let manifest = match manifest(&form) {
        Ok(manifest) => manifest,
        Err(refused) => return refused,
    };
    let name = form.get("name").map_or("", |name| name.trim());
    let slug = slug_of(name);
    if slug.is_empty() {
        return refused("Name can't be blank");
    }
    let mut made = tokens.made.lock().unwrap();
    if made.iter().any(|app| app.slug == slug) || format!("{slug}[bot]") == BOT_LOGIN {
        return refused("Name has already been taken");
    }
    let code = random_hex(40);
    let mut back = manifest["redirect_url"]
        .as_str()
        .and_then(|url| reqwest::Url::parse(url).ok())
        .expect("a manifest checked");
    back.query_pairs_mut().append_pair("code", &code);
    if let Some(state) = form.get("state").filter(|state| !state.is_empty()) {
        back.query_pairs_mut().append_pair("state", state);
    }
    let id = made.last().map_or(FIRST_ID, |app| app.id) + 1;
    made.push(Made {
        id,
        name: name.to_owned(),
        slug,
        org,
        manifest,
        created: tokens.clock.now(),
        client_id: format!("Iv23{}", random_hex(16)),
        code: Some(code),
        public_key: None,
    });
    drop(made);
    (StatusCode::FOUND, [(header::LOCATION, back.to_string())]).into_response()
}

/// The owner's Apps.
async fn listed(State(tokens): State<Arc<Tokens>>, Org(org): Org) -> Response {
    let made = tokens.made.lock().unwrap().clone();
    let apps = made.iter().filter(|app| app.org == org);
    let body = apps.fold(String::new(), |mut out, app| {
        let (name, slug) = (escape(&app.name), &app.slug);
        let _ = write!(
            out,
            "<li><form method=\"post\" action=\"{}/delete\">{name} (<code>{slug}</code>, id {}) \
             <button name=\"slug\" value=\"{slug}\">Delete GitHub App</button></form></li>",
            escape(&apps_of(org.as_deref())),
            app.id
        );
        out
    });
    page(StatusCode::OK, "GitHub Apps", &format!("<ul>{body}</ul>"))
}

/// Deletes the owner's App the form names, and goes back to the others.
async fn delete(
    State(tokens): State<Arc<Tokens>>,
    Org(org): Org,
    Form(form): Form<Params>,
) -> Response {
    let mut made = tokens.made.lock().unwrap();
    made.retain(|app| app.org != org || Some(&app.slug) != form.get("slug"));
    drop(made);
    Redirect::to(&apps_of(org.as_deref())).into_response()
}

/// The App of the code, once, with the secrets GitHub shows then alone.
async fn convert(
    State(tokens): State<Arc<Tokens>>,
    headers: header::HeaderMap,
    UrlPath(code): UrlPath<String>,
) -> Response {
    let Ok((private, public)) = app_key_pair() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let now = tokens.clock.now();
    let mut made = tokens.made.lock().unwrap();
    let app = made
        .iter_mut()
        .find(|app| app.code.as_ref() == Some(&code) && now < app.created + CODE_LIFETIME);
    let Some(app) = app else {
        return not_found("Not Found");
    };
    app.code = None;
    app.public_key = Some(public);
    let mut answer = app.json(&base(&headers));
    drop(made);
    answer["client_secret"] = random_hex(40).into();
    answer["webhook_secret"] = random_hex(40).into();
    answer["pem"] = pkcs1(&private).into();
    (StatusCode::CREATED, Json(answer)).into_response()
}

/// The PKCS#1 PEM of a private key in PKCS#8 PEM: the octet string that ends
/// PKCS#8's sequence (version, algorithm, key) is the PKCS#1 key.
fn pkcs1(private: &str) -> String {
    let body: String = (private.lines().filter(|line| !line.starts_with('-'))).collect();
    let der = STANDARD.decode(body).expect("the key's PEM");
    let (sequence, _) = element(&der);
    let (_version, rest) = element(sequence);
    let (_algorithm, rest) = element(rest);
    pem("RSA PRIVATE KEY", element(rest).0)
}

/// The content of the DER element `der` starts with, and what follows it.
fn element(der: &[u8]) -> (&[u8], &[u8]) {
    let (length, start) = if der[1] < 0x80 {
        (usize::from(der[1]), 2)
    } else {
        // the length's own length, then the length
        let start = 2 + usize::from(der[1] & 0x7f);
        let length = (der[2..start].iter()).fold(0, |n, byte| n << 8 | usize::from(*byte));
        (length, start)
    };
    der[start..].split_at(length)
}

/// `GET /app`: the App made here whose JWT the request carries.
///
/// shortcut: the stand's own App is not shown; add it once something reads it.
async fn app(State(tokens): State<Arc<Tokens>>, headers: header::HeaderMap) -> Response {
    let made = tokens.made.lock().unwrap().clone();
    let app = made.iter().find(|app| signed(&tokens, &headers, app));
    app.map_or_else(undecoded, |app| {
        Json(app.json(&base(&headers))).into_response()
    })
}

/// Whether the request carries the JWT of `app`.
fn signed(tokens: &Tokens, headers: &header::HeaderMap, app: &Made) -> bool {
    let key = app.public_key.as_ref();
    let key = key.and_then(|key| DecodingKey::from_rsa_pem(key.as_bytes()).ok());
    key.is_some_and(|key| tokens.signed(headers, &app.id.to_string(), &key))
}

impl Tokens {
    /// Whether the request carries the JWT of an App made of a manifest.
    pub(super) fn made_signed(&self, headers: &header::HeaderMap) -> bool {
        let made = self.made.lock().unwrap().clone();
        made.iter().any(|app| signed(self, headers, app))
    }
}

/// Where GitHub has the App installed.
async fn install_page(
    State(tokens): State<Arc<Tokens>>,
    UrlPath(slug): UrlPath<String>,
) -> Response {
    let known = tokens.made.lock().unwrap().iter().any(|a| a.slug == slug);
    if !known {
        return page(StatusCode::NOT_FOUND, "Not Found", "<p>No such App.</p>");
    }
    let body = format!(
        "<p>On GitHub, the owner of <code>{slug}</code> chooses here the repositories it is installed on. This fake installs the stand's own App alone.</p>"
    );
    page(StatusCode::OK, "Install the GitHub App", &body)
}
