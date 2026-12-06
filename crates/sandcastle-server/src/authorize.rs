//! The browser flow of PRD §11.2 for public clients, pre-registered or
//! identified by the URL of their Client ID Metadata Document: OAuth 2.1
//! authorization code with PKCE (S256) at `/authorize`, Sandcastle's own
//! consent page, the GitHub App's user authorization as the upstream leg
//! (with PKCE and a state of its own) and its callback at
//! `/oauth/callback`, the redemption of the code at `/oauth/token` and the
//! rotation of its refresh tokens there.
//!
//! A pending authorization (10 minutes) and a code (5 minutes, on the
//! injected clock) live in memory; refresh tokens live in the Store
//! (`sandcastle_core::refresh`). A pending authorization is bound to the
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
use sandcastle_core::{config::Client, pkce, providers::DOCUMENT_LIMIT, refresh};
use serde_json::{Value, json};

use crate::{
    CLI_CALLBACK_PATH, CLI_CLIENT_ID,
    auth::{Auth, issued, oauth_error},
};

/// How long a pending authorization and a code live, in seconds.
const PENDING_LIFETIME: u64 = 600;
const CODE_LIFETIME: u64 = 300;
/// The cookie that binds a pending authorization to its browser.
const COOKIE_NAME: &str = "sandcastle_browser";
/// How long the fetch of a client's metadata document may take, body
/// included, on the injected clock.
pub const DOCUMENT_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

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
        self.ops.settings.clients.iter().find(|c| c.id == id)
    }

    /// The client `id` as the consent page shows it (its name, and what
    /// follows the name in parentheses), when it may use `redirect_uri`;
    /// else the error page's message. An `http://` or `https://` id is the
    /// URL of the client's metadata document, even where `clients` lists
    /// the same string; the CLI's id is built in; any other id is looked up
    /// in `clients`.
    async fn resolve(
        &self,
        id: &str,
        redirect_uri: Option<&str>,
    ) -> Result<(String, String), String> {
        if id.starts_with("https://") || id.starts_with("http://") {
            return self.document(id, redirect_uri).await;
        }
        if id == CLI_CLIENT_ID {
            redirect_uri
                .filter(|r| cli_callback(r))
                .ok_or("the Sandcastle CLI's redirect URI is its loopback callback: http://127.0.0.1:<port>/callback or http://[::1]:<port>/callback")?;
            return Ok((
                "Sandcastle CLI".into(),
                "the command-line client built into Sandcastle".into(),
            ));
        }
        let client = self
            .client(id)
            .ok_or("the client is not known to this Sandcastle")?;
        redirect_uri
            .filter(|r| client.redirect_uris.iter().any(|u| u == r))
            .ok_or("the redirect URI is not one the client registered")?;
        Ok((client.name.clone(), client.id.clone()))
    }

    /// The client whose metadata document is at `url`, fetched within
    /// [`DOCUMENT_DEADLINE`] and checked: shown by its `client_name` (else
    /// its URL) and the host of its URL.
    async fn document(
        &self,
        url: &str,
        redirect_uri: Option<&str>,
    ) -> Result<(String, String), String> {
        let refuse = |why: String| {
            self.say(&format!("client metadata document {url}: {why}"));
            Err(why)
        };
        if url.starts_with("http://") && !self.ops.settings.allow_http_client_ids {
            return refuse("this Sandcastle accepts only https:// client ids".into());
        }
        let Some(host) = url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
        else {
            return refuse("the client id is not a valid URL".into());
        };
        let fetched = tokio::select! {
            biased;
            body = self.ops.documents.fetch(url) => Some(body),
            () = self.ops.clock.sleep(DOCUMENT_DEADLINE) => None,
        };
        let body = match fetched {
            Some(Ok(body)) => body,
            Some(Err(e)) => {
                return refuse(format!(
                    "the client's metadata document could not be fetched: {e:#}"
                ));
            }
            None => {
                return refuse(format!(
                    "the client's metadata document did not arrive within {}s",
                    DOCUMENT_DEADLINE.as_secs()
                ));
            }
        };
        match checked(&body, url, redirect_uri) {
            Ok(name) => Ok((
                name.unwrap_or_else(|| url.into()),
                format!("described at {host}"),
            )),
            Err(why) => refuse(why.into()),
        }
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

/// The `client_name` of the metadata document `body` when it is the
/// document of the public client `url` and lists `redirect_uri`; else why
/// it cannot be used.
fn checked(
    body: &[u8],
    url: &str,
    redirect_uri: Option<&str>,
) -> Result<Option<String>, &'static str> {
    if body.len() > DOCUMENT_LIMIT {
        return Err("the client's metadata document is too large");
    }
    let Ok(Value::Object(doc)) = serde_json::from_slice::<Value>(body) else {
        return Err("the client's metadata document is not a JSON object");
    };
    let text = |name| doc.get(name).and_then(Value::as_str);
    if text("client_id") != Some(url) {
        return Err("the client's metadata document names another client_id");
    }
    let uris = doc.get("redirect_uris").and_then(Value::as_array);
    let listed = uris.is_some_and(|uris| {
        redirect_uri.is_some_and(|r| uris.iter().any(|u| u.as_str() == Some(r)))
    });
    if !listed {
        return Err("the redirect URI is not one the client's metadata document lists");
    }
    if doc.contains_key("client_secret") {
        return Err(
            "the client's metadata document has a client_secret: it is not a public client",
        );
    }
    if text("token_endpoint_auth_method") != Some("none") {
        return Err(
            "the client's metadata document's token_endpoint_auth_method is not none: it is not a public client",
        );
    }
    Ok(text("client_name").map(str::to_owned))
}

/// Whether `uri` is one of the CLI's two loopback callbacks on some port
/// (RFC 8252 §7.3, §8.4): exactly `http://127.0.0.1:<port>/callback` or
/// `http://[::1]:<port>/callback`, the port in decimal without a leading
/// zero; no other host, scheme, path, query or fragment.
fn cli_callback(uri: &str) -> bool {
    ["http://127.0.0.1:", "http://[::1]:"].iter().any(|host| {
        let port = uri
            .strip_prefix(host)
            .and_then(|rest| rest.strip_suffix(CLI_CALLBACK_PATH));
        port.is_some_and(|port| {
            !port.starts_with('0')
                && port.bytes().all(|b| b.is_ascii_digit())
                && port.parse::<u16>().is_ok()
        })
    })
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
    let Some(client) = params.once("client_id") else {
        return error_page("the client is not known to this Sandcastle");
    };
    let redirect = params.once("redirect_uri");
    let (name, about) = match auth.resolve(client, redirect).await {
        Ok(shown) => shown,
        Err(why) => return error_page(&why),
    };
    let redirect_uri = redirect.expect("a client is resolved only with its redirect URI");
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
                client: client.into(),
                redirect_uri: redirect_uri.into(),
                state: state.map(str::to_owned),
                challenge: challenge.into(),
                expires: now + PENDING_LIFETIME,
                upstream: None,
            },
        );
    }
    let body = format!(
        "<p>The application <strong>{name}</strong> ({about}) asks for a Sandcastle access token for your GitHub account.</p>\
         <p>If you approve, GitHub tells Sandcastle who you are, and you are sent back to <strong>{host}</strong> with a code for that token.</p>\
         <form method=\"post\" action=\"{action}\"><input type=\"hidden\" name=\"id\" value=\"{id}\">\
         <button name=\"decision\" value=\"approve\">Approve</button> <button name=\"decision\" value=\"decline\">Decline</button></form>",
        name = escape(&name),
        about = escape(&about),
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
    with_refresh(auth, &grant.client, &grant.account)
}

/// `grant_type=refresh_token`: a live refresh token of the presenting
/// client, whose account `allow` still holds, is used up for a new access
/// token and a new refresh token. A refused one is not used up.
pub fn rotate(auth: &Auth, form: &HashMap<String, String>) -> Response {
    let get = |name| form.get(name).map(String::as_str).filter(|v| !v.is_empty());
    let (Some(token), Some(client)) = (get("refresh_token"), get("client_id")) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "refresh_token and client_id are required",
        );
    };
    let rotated = refresh::rotate(&*auth.ops.store, auth.now(), token, client, |a| {
        auth.allowed(a)
    });
    match rotated {
        Ok(Ok((account, token))) => {
            auth.say(&format!(
                "refresh of client {client}: a new pair for {account}"
            ));
            issued(auth, &account, json!({"refresh_token": token}))
        }
        Ok(Err(why)) => oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", why),
        Err(e) => unstored(auth, client, &e),
    }
}

/// The answer that issues an access token and a refresh token of `client`
/// for `account`.
fn with_refresh(auth: &Auth, client: &str, account: &str) -> Response {
    match refresh::issue(&*auth.ops.store, auth.now(), client, account) {
        Ok(token) => issued(auth, account, json!({"refresh_token": token})),
        Err(e) => unstored(auth, client, &e),
    }
}

/// The answer when the Store fails a refresh token's record (whose key is a
/// hash: the error names no token).
fn unstored(auth: &Auth, client: &str, e: &sandcastle_core::store::StoreError) -> Response {
    auth.say(&format!(
        "refresh token of client {client}: the Store failed: {e}"
    ));
    oauth_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "temporarily_unavailable",
        "the refresh token could not be recorded or read",
    )
}

#[cfg(test)]
mod tests {
    use super::cli_callback;

    #[test]
    fn the_cli_callback_is_a_loopback_address_any_port_and_its_path_alone() {
        for good in [
            "http://127.0.0.1:1/callback",
            "http://127.0.0.1:65535/callback",
            "http://[::1]:8080/callback",
        ] {
            assert!(cli_callback(good), "{good}");
        }
        for bad in [
            "http://127.0.0.1/callback",
            "http://127.0.0.1:/callback",
            "http://127.0.0.1:080/callback",
            "http://127.0.0.1:65536/callback",
            "http://127.0.0.1:+80/callback",
            "http://127.0.0.1:80/callback?x=1",
            "http://127.0.0.1:80/callback#x",
            "http://127.0.0.1:80/callback/",
            "http://127.0.0.1:80/other",
            "http://127.0.0.2:80/callback",
            "http://localhost:80/callback",
            "https://127.0.0.1:80/callback",
            "http://user@127.0.0.1:80/callback",
            "http://evil.test/x?http://127.0.0.1:80/callback",
        ] {
            assert!(!cli_callback(bad), "{bad}");
        }
    }
}
