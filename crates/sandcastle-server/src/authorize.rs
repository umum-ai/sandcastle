//! The browser flow of PRD §11.2 for pre-registered public clients: OAuth 2.1
//! authorization code with PKCE (S256) at `/authorize`, Sandcastle's own
//! consent page, the GitHub App's user authorization as the upstream leg
//! (with PKCE and a state of its own) and its callback at
//! `/oauth/callback`, and the redemption of the code at `/oauth/token`.
//!
//! A pending authorization (10 minutes) and a code (5 minutes, on the
//! injected clock) live in memory. A pending authorization is bound to the
//! browser that opened it by a cookie and is used once: by the consent, then
//! by the callback. Every GitHub code and token is dropped where it was
//! used: never stored, logged or echoed.

use std::collections::{HashMap, HashSet};

use axum::{
    Form,
    extract::{Query, State},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, COOKIE, LOCATION, SET_COOKIE},
    },
    response::{Html, IntoResponse, Response},
};
use sandcastle_core::{config::Client, pkce};
use serde_json::json;

use crate::auth::{Auth, issued, oauth_error};

/// How long a pending authorization and a code live, in seconds.
const PENDING_LIFETIME: u64 = 600;
const CODE_LIFETIME: u64 = 300;
/// The cookie that binds a pending authorization to its browser.
const COOKIE_NAME: &str = "sandcastle_browser";

/// The pending authorizations, by their id (before the consent) or by the
/// upstream state (after it), and the codes not redeemed yet.
#[derive(Default)]
pub struct Flow {
    pending: HashMap<String, Pending>,
    codes: HashMap<String, Code>,
}

struct Pending {
    /// The value of its browser's cookie.
    browser: String,
    client: String,
    redirect_uri: String,
    state: Option<String>,
    challenge: String,
    expires: u64,
    /// The upstream leg's verifier, once the consent sent the browser to
    /// GitHub.
    upstream: Option<String>,
}

struct Code {
    client: String,
    redirect_uri: String,
    challenge: String,
    account: String,
    expires: u64,
}

impl Flow {
    /// Drops what has expired, so abandoned authorizations do not pile up.
    fn prune(&mut self, now: u64) {
        self.pending.retain(|_, p| p.expires > now);
        self.codes.retain(|_, c| c.expires > now);
    }

    /// Takes the pending authorization `key` of the stage `upstream` (before
    /// or after the consent) when `browser` is its browser's and it has not
    /// expired; else leaves it as it is.
    fn take(
        &mut self,
        key: &str,
        browser: Option<&str>,
        upstream: bool,
        now: u64,
    ) -> Option<Pending> {
        let pending = self.pending.get(key)?;
        let ours = Some(pending.browser.as_str()) == browser
            && pending.upstream.is_some() == upstream
            && pending.expires > now;
        ours.then(|| self.pending.remove(key))?
    }
}

impl Auth {
    fn now(&self) -> u64 {
        self.ops.clock.now().as_secs()
    }

    fn say(&self, line: &str) {
        (self.ops.say)(line)
    }

    fn client(&self, id: &str) -> Option<&Client> {
        self.ops.config.clients.iter().find(|c| c.id == id)
    }

    fn callback(&self) -> String {
        format!("{}/oauth/callback", self.url())
    }

    fn flow(&self) -> std::sync::MutexGuard<'_, Flow> {
        self.flow.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The request's parameters, each once: a repeated one is in `repeated`.
struct Params {
    values: HashMap<String, String>,
    repeated: HashSet<String>,
}

impl Params {
    fn new(fields: Vec<(String, String)>) -> Self {
        let mut values = HashMap::new();
        let mut repeated = HashSet::new();
        for (name, value) in fields {
            match values.entry(name) {
                std::collections::hash_map::Entry::Occupied(seen) => {
                    repeated.insert(seen.key().clone());
                }
                std::collections::hash_map::Entry::Vacant(free) => {
                    free.insert(value);
                }
            }
        }
        Self { values, repeated }
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    /// The value of `name` when it is given once and not empty.
    fn once(&self, name: &str) -> Option<&str> {
        self.get(name)
            .filter(|v| !v.is_empty() && !self.repeated.contains(name))
    }
}

/// Escapes text for HTML, in content and in attribute values.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// A page of Sandcastle's own, which no other site may frame.
fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body><h1>{title}</h1>{body}</body></html>"
    );
    (
        status,
        [
            (CACHE_CONTROL, "no-store"),
            (axum::http::header::X_FRAME_OPTIONS, "DENY"),
            (
                CONTENT_SECURITY_POLICY,
                "frame-ancestors 'none'; default-src 'none'; style-src 'unsafe-inline'",
            ),
            (axum::http::header::REFERRER_POLICY, "no-referrer"),
        ],
        Html(html),
    )
        .into_response()
}

/// Sandcastle's error page: the browser is sent nowhere.
fn error_page(message: &str) -> Response {
    let body = format!("<p>{}</p>", escape(message));
    page(StatusCode::BAD_REQUEST, "Authorization refused", &body)
}

/// A redirect of the browser to `url`.
fn redirect(url: &str) -> Response {
    match HeaderValue::from_str(url) {
        Ok(url) => (StatusCode::SEE_OTHER, [(LOCATION, url)]).into_response(),
        Err(_) => error_page("the redirect URI is not a valid URL"),
    }
}

/// The browser back at the client's `redirect_uri` with `fields` and the
/// client's `state`.
fn to_client(redirect_uri: &str, state: Option<&str>, fields: &[(&str, &str)]) -> Response {
    let Ok(mut url) = url::Url::parse(redirect_uri) else {
        return error_page("the redirect URI is not a valid URL");
    };
    {
        let mut query = url.query_pairs_mut();
        query.extend_pairs(fields);
        if let Some(state) = state {
            query.append_pair("state", state);
        }
    }
    redirect(url.as_str())
}

/// An OAuth error at the client's `redirect_uri`, with its `state`.
fn client_error(
    redirect_uri: &str,
    state: Option<&str>,
    error: &str,
    description: &str,
) -> Response {
    let fields = [("error", error), ("error_description", description)];
    to_client(redirect_uri, state, &fields)
}

/// The value of the browser's cookie, if it sent one.
fn browser(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE_NAME)
        .map(|(_, value)| value)
}

/// `GET /authorize`: an unknown client or a redirect URI it did not register
/// gets the error page; any other error of the request goes back to the
/// redirect URI; a valid request gets the consent page.
pub async fn authorize(
    State(auth): State<Auth>,
    headers: HeaderMap,
    query: Result<Query<Vec<(String, String)>>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Ok(Query(fields)) = query else {
        return error_page("the request's parameters cannot be read");
    };
    // `scope` and `resource` are ignored: a token's audience is always this
    // instance. RFC 8707 lets a client send several `resource`s, so they go
    // before the check for repeated parameters.
    let params = Params::new(
        fields
            .into_iter()
            .filter(|(n, _)| n != "resource")
            .collect(),
    );
    let Some(client) = params.once("client_id").and_then(|id| auth.client(id)) else {
        return error_page("the client is not known to this Sandcastle");
    };
    let Some(redirect_uri) = params
        .once("redirect_uri")
        .filter(|r| client.redirect_uris.iter().any(|u| u == r))
    else {
        return error_page("the redirect URI is not one the client registered");
    };
    let Some(host) = url::Url::parse(redirect_uri)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
    else {
        return error_page("the client's redirect URI is not a valid URL");
    };
    let state = params.get("state");
    let back = |error, description| client_error(redirect_uri, state, error, description);
    if let Some(name) = params.repeated.iter().next() {
        return back(
            "invalid_request",
            &format!("the parameter {name} is repeated"),
        );
    }
    match params.get("response_type") {
        Some("code") => {}
        None => return back("invalid_request", "response_type is missing"),
        Some(_) => {
            return back(
                "unsupported_response_type",
                "the only response type is code",
            );
        }
    }
    let Some(challenge) = params.once("code_challenge") else {
        return back("invalid_request", "code_challenge is required (PKCE)");
    };
    if params.get("code_challenge_method") != Some("S256") {
        return back("invalid_request", "code_challenge_method must be S256");
    }
    if !pkce::valid_challenge(challenge) {
        return back(
            "invalid_request",
            "code_challenge is not an S256 challenge (43 base64url characters)",
        );
    }
    let now = auth.now();
    // The browser's cookie is kept when it has one, so it can run two flows at once.
    let cookie = browser(&headers)
        .filter(|c| pkce::valid_challenge(c))
        .map_or_else(pkce::random, str::to_owned);
    let id = pkce::random();
    {
        let mut flow = auth.flow();
        flow.prune(now);
        flow.pending.insert(
            id.clone(),
            Pending {
                browser: cookie.clone(),
                client: client.id.clone(),
                redirect_uri: redirect_uri.into(),
                state: state.map(str::to_owned),
                challenge: challenge.into(),
                expires: now + PENDING_LIFETIME,
                upstream: None,
            },
        );
    }
    let body = format!(
        "<p>The application <strong>{name}</strong> ({id_text}) asks for a Sandcastle access token for your GitHub account.</p>\
         <p>If you approve, GitHub tells Sandcastle who you are, and you are sent back to <strong>{host}</strong> with a code for that token.</p>\
         <form method=\"post\" action=\"{action}\"><input type=\"hidden\" name=\"id\" value=\"{id}\">\
         <button name=\"decision\" value=\"approve\">Approve</button> <button name=\"decision\" value=\"decline\">Decline</button></form>",
        name = escape(&client.name),
        id_text = escape(&client.id),
        host = escape(&host),
        // the advertised endpoint, so an instance under a path prefix gets the decision
        action = escape(&format!("{}/authorize", auth.url())),
    );
    let mut response = page(StatusCode::OK, "Authorize an application", &body);
    let secure = if auth.url().starts_with("https://") {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "{COOKIE_NAME}={cookie}; Path=/; Max-Age={PENDING_LIFETIME}; HttpOnly; SameSite=Lax{secure}"
    );
    if let Ok(cookie) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(SET_COOKIE, cookie);
    }
    response
}

/// The page for a pending authorization this browser cannot use.
fn no_pending() -> Response {
    error_page(
        "this authorization is unknown, expired or already used, or it was started in another browser",
    )
}

/// `POST /authorize`: the consent. Approval sends the browser to the GitHub
/// App's user authorization; anything else ends at the client with
/// `access_denied`.
pub async fn consent(
    State(auth): State<Auth>,
    headers: HeaderMap,
    form: Result<Form<Vec<(String, String)>>, axum::extract::rejection::FormRejection>,
) -> Response {
    let Ok(Form(fields)) = form else {
        return no_pending();
    };
    let params = Params::new(fields);
    let now = auth.now();
    let id = params.once("id").unwrap_or_default();
    let Some(mut pending) = auth.flow().take(id, browser(&headers), false, now) else {
        return no_pending();
    };
    let state = pending.state.clone();
    if params.once("decision") != Some("approve") {
        auth.say(&format!(
            "authorization of client {}: declined on the consent page",
            pending.client
        ));
        return client_error(
            &pending.redirect_uri,
            state.as_deref(),
            "access_denied",
            "the authorization was declined",
        );
    }
    let verifier = pkce::random();
    let upstream_state = pkce::random();
    let url =
        auth.ops
            .github
            .authorize_url(&upstream_state, &pkce::s256(&verifier), &auth.callback());
    match url {
        Ok(url) => {
            pending.upstream = Some(verifier);
            auth.flow().pending.insert(upstream_state, pending);
            redirect(&url)
        }
        Err(e) => {
            auth.say(&format!(
                "authorization of client {}: no GitHub user authorization: {e:#}",
                pending.client
            ));
            client_error(
                &pending.redirect_uri,
                state.as_deref(),
                "temporarily_unavailable",
                "GitHub's user authorization is not available",
            )
        }
    }
}

/// `GET /oauth/callback`: GitHub's answer. The upstream code is exchanged,
/// GitHub tells the account, and an allowed account's browser goes back to
/// the client with a code of Sandcastle's own.
pub async fn callback(
    State(auth): State<Auth>,
    headers: HeaderMap,
    query: Result<Query<Vec<(String, String)>>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Ok(Query(fields)) = query else {
        return no_pending();
    };
    let params = Params::new(fields);
    let now = auth.now();
    let key = params.once("state").unwrap_or_default();
    let Some(pending) = auth.flow().take(key, browser(&headers), true, now) else {
        return no_pending();
    };
    let client = pending.client.as_str();
    let back = |error, description| {
        client_error(
            &pending.redirect_uri,
            pending.state.as_deref(),
            error,
            description,
        )
    };
    let unavailable = |what: &str| {
        auth.say(&format!("authorization of client {client}: {what}"));
        back("temporarily_unavailable", "GitHub did not tell the account")
    };
    if let Some(error) = params.get("error") {
        if error == "access_denied" {
            auth.say(&format!(
                "authorization of client {client}: declined at GitHub"
            ));
            return back("access_denied", "the authorization was declined at GitHub");
        }
        // GitHub's error codes are fixed words; anything else is not shown.
        let shown = if error.bytes().all(|c| c.is_ascii_lowercase() || c == b'_') {
            error
        } else {
            "an error"
        };
        return unavailable(&format!("GitHub answered {shown}"));
    }
    let Some(code) = params.once("code") else {
        return unavailable("GitHub sent no code");
    };
    let Some(verifier) = pending.upstream.as_deref() else {
        return no_pending();
    };
    let github = &auth.ops.github;
    // Neither port names the code or the token in its errors.
    let token = match github.exchange_code(code, verifier, &auth.callback()).await {
        Ok(token) => token,
        Err(e) => return unavailable(&format!("GitHub's code exchange failed: {e:#}")),
    };
    let account = match github.user(&token).await {
        Ok(Some(account)) => account,
        Ok(None) => return unavailable("GitHub refused the user token it issued"),
        Err(e) => return unavailable(&format!("GitHub did not tell the account: {e:#}")),
    };
    if !auth.allowed(&account) {
        auth.say(&format!(
            "authorization of client {client}: {account} is not allowed"
        ));
        return back(
            "access_denied",
            "the GitHub account is not allowed on this instance",
        );
    }
    let code = pkce::random();
    // The code's five minutes start now, not before GitHub answered.
    let now = auth.now();
    {
        let mut flow = auth.flow();
        flow.prune(now);
        flow.codes.insert(
            code.clone(),
            Code {
                client: pending.client.clone(),
                redirect_uri: pending.redirect_uri.clone(),
                challenge: pending.challenge.clone(),
                account: account.clone(),
                expires: now + CODE_LIFETIME,
            },
        );
    }
    auth.say(&format!(
        "authorization of client {client}: a code for {account}"
    ));
    to_client(
        &pending.redirect_uri,
        pending.state.as_deref(),
        &[("code", &code)],
    )
}

/// `grant_type=authorization_code`: a code is redeemed on its first
/// presentation, whatever its outcome, so concurrent presentations give one
/// token and a replay is refused.
pub fn redeem(auth: &Auth, form: &HashMap<String, String>) -> Response {
    let get = |name| form.get(name).map(String::as_str).filter(|v| !v.is_empty());
    let (Some(code), Some(client), Some(redirect_uri), Some(verifier)) = (
        get("code"),
        get("client_id"),
        get("redirect_uri"),
        get("code_verifier"),
    ) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "code, client_id, redirect_uri and code_verifier are required",
        );
    };
    let refuse = |description| oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", description);
    let now = auth.now();
    let Some(grant) = auth.flow().codes.remove(code) else {
        return refuse("the code is unknown, expired or already used");
    };
    if grant.expires <= now {
        return refuse("the code is unknown, expired or already used");
    }
    if grant.client != client || grant.redirect_uri != redirect_uri {
        return refuse("the code was issued to another client or redirect URI");
    }
    if !pkce::valid_verifier(verifier) || pkce::s256(verifier) != grant.challenge {
        return refuse("the code_verifier does not match the code_challenge");
    }
    if !auth.allowed(&grant.account) {
        return refuse("the account is no longer allowed on this instance");
    }
    issued(auth, &grant.account, json!({}))
}
