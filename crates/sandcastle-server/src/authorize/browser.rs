//! The handlers of the browser's legs: `/authorize`, its consent and the callback.

use axum::{
    Form,
    extract::{Query, State},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{COOKIE, SET_COOKIE},
    },
    response::Response,
};
use sandcastle_core::pkce;

use super::{
    CODE_LIFETIME, COOKIE_NAME, Code, PENDING_LIFETIME, Pending,
    page::{client_error, error_page, escape, page, redirect, to_client},
    params::Params,
};
use crate::auth::Auth;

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
    let (ops, github) = (&auth.ops, &auth.ops.github);
    // Neither port names the code or the token in its errors; each call is
    // bounded on the clock, so a GitHub that never answers fails the login.
    let callback = auth.callback();
    let exchange = github.exchange_code(code, verifier, &callback);
    let token = match ops.bounded("GitHub's code exchange", exchange).await {
        Ok(token) => token,
        Err(e) => return unavailable(&format!("GitHub's code exchange failed: {e:#}")),
    };
    let account = match ops.bounded("GitHub's user read", github.user(&token)).await {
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
