//! The GitHub App's user authorization: `/login/oauth/authorize`, its
//! `access_token`, `/user` and the demo client's redirect page.

use std::{
    collections::HashMap,
    fmt::Write as _,
    sync::{Arc, Mutex},
};

use axum::{
    Json,
    extract::{Form, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{
    BOTS, USERS, escape,
    page::page,
    request::{Params, presented},
};

/// The GitHub App whose user authorization the fake serves: its client id
/// and client secret.
#[derive(Debug, Clone)]
pub struct App {
    pub client_id: String,
    pub client_secret: String,
}

/// The prefix of the codes the user authorization issues, so a search can
/// find one that leaked (GitHub's own codes have none).
pub const CODE_PREFIX: &str = "fakecode_";
/// The prefix of the user tokens it issues, GitHub's for a GitHub App's user
/// token.
pub const TOKEN_PREFIX: &str = "ghu_";

/// The user authorization's state: the codes not redeemed yet and the user
/// tokens issued, in memory.
#[derive(Default)]
pub(super) struct Oauth {
    pub(super) app: Option<App>,
    pub(super) codes: Mutex<HashMap<String, Grant>>,
    pub(super) tokens: Mutex<HashMap<String, String>>,
    /// The stand's `(login, token)` of each demo account or bot, in place of
    /// the fixed ones.
    pub(super) accounts: Option<Vec<(String, String)>>,
}

impl Oauth {
    /// The demo account or bot whose token `token` is.
    pub(super) fn login_of(&self, token: &str) -> Option<String> {
        let fixed = || USERS.iter().chain(&BOTS).find(|(_, t)| *t == token);
        self.accounts.as_ref().map_or_else(
            || fixed().map(|(l, _)| (*l).to_owned()),
            |accounts| {
                accounts
                    .iter()
                    .find(|(_, t)| t == token)
                    .map(|(l, _)| l.clone())
            },
        )
    }
}

/// What a code was issued for.
pub(super) struct Grant {
    login: String,
    redirect_uri: String,
    challenge: Option<String>,
}

pub(super) async fn user(State(oauth): State<Arc<Oauth>>, headers: header::HeaderMap) -> Response {
    let presented = presented(&headers);
    let issued = oauth.tokens.lock().unwrap().get(presented).cloned();
    let login = issued.or_else(|| oauth.login_of(presented));
    match login.and_then(|login| Some((USERS.iter().position(|(l, _)| *l == login)? + 1, login))) {
        Some((id, login)) => {
            Json(json!({"login": login, "id": id, "type": "User"})).into_response()
        }
        None => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"message": "Bad credentials"})),
        )
            .into_response(),
    }
}

/// The App the request names, or the page GitHub shows for another.
fn app_of<'a>(oauth: &'a Oauth, params: &Params) -> Result<&'a App, Response> {
    oauth
        .app
        .as_ref()
        .filter(|app| params.get("client_id") == Some(&app.client_id))
        .ok_or_else(|| {
            page(
                StatusCode::NOT_FOUND,
                "Not Found",
                "<p>No such application.</p>",
            )
        })
}

/// The user authorization page: a demo account to sign in as, or cancel.
pub(super) async fn authorize_page(
    State(oauth): State<Arc<Oauth>>,
    Query(params): Query<Params>,
) -> Response {
    let app = match app_of(&oauth, &params) {
        Ok(app) => app,
        Err(page) => return page,
    };
    // shortcut: any redirect_uri is taken, where GitHub takes only the App's
    // callback URLs; check it once the fake knows the App's callback.
    if params.get("redirect_uri").is_none_or(String::is_empty) {
        return page(
            StatusCode::BAD_REQUEST,
            "Bad request",
            "<p>redirect_uri is missing.</p>",
        );
    }
    if params.contains_key("code_challenge")
        && params.get("code_challenge_method").map(String::as_str) != Some("S256")
    {
        return page(
            StatusCode::BAD_REQUEST,
            "Bad request",
            "<p>code_challenge_method must be S256.</p>",
        );
    }
    let hidden = ["client_id", "redirect_uri", "state", "code_challenge"]
        .iter()
        .filter_map(|name| params.get(*name).map(|value| (name, value)))
        .fold(String::new(), |mut out, (name, value)| {
            let _ = write!(
                out,
                "<input type=\"hidden\" name=\"{name}\" value=\"{}\">",
                escape(value)
            );
            out
        });
    let accounts = USERS.iter().fold(String::new(), |mut out, (login, _)| {
        let _ = write!(
            out,
            "<button name=\"login\" value=\"{login}\">Sign in as {login}</button> "
        );
        out
    });
    let body = format!(
        "<p>The GitHub App {} asks to know your account.</p><form method=\"post\" action=\"/login/oauth/authorize\">{hidden}{accounts}<button name=\"cancel\" value=\"1\">Cancel</button></form>",
        escape(&app.client_id)
    );
    page(StatusCode::OK, "Authorize the GitHub App", &body)
}

/// The person's choice: back to `redirect_uri` with a code and the state, or
/// with `access_denied`.
pub(super) async fn authorize_decision(
    State(oauth): State<Arc<Oauth>>,
    Form(params): Form<Params>,
) -> Response {
    if let Err(page) = app_of(&oauth, &params) {
        return page;
    }
    let Some(redirect_uri) = params.get("redirect_uri") else {
        return page(
            StatusCode::BAD_REQUEST,
            "Bad request",
            "<p>redirect_uri is missing.</p>",
        );
    };
    let Ok(mut back) = reqwest::Url::parse(redirect_uri) else {
        return page(
            StatusCode::BAD_REQUEST,
            "Bad request",
            "<p>redirect_uri is no URL.</p>",
        );
    };
    let login = params
        .get("login")
        .filter(|l| USERS.iter().any(|(u, _)| u == *l));
    match login {
        Some(login) if !params.contains_key("cancel") => {
            let code = format!("{CODE_PREFIX}{}", random_hex(20));
            let grant = Grant {
                login: login.clone(),
                redirect_uri: redirect_uri.clone(),
                challenge: params.get("code_challenge").cloned(),
            };
            oauth.codes.lock().unwrap().insert(code.clone(), grant);
            back.query_pairs_mut().append_pair("code", &code);
        }
        _ => {
            back.query_pairs_mut()
                .append_pair("error", "access_denied")
                .append_pair("error_description", "The user has denied your application access.")
                .append_pair(
                    "error_uri",
                    "https://docs.github.com/apps/managing-oauth-apps/troubleshooting-authorization-request-errors/#access-denied",
                );
        }
    }
    if let Some(state) = params.get("state") {
        back.query_pairs_mut().append_pair("state", state);
    }
    (StatusCode::FOUND, [(header::LOCATION, back.to_string())]).into_response()
}

/// `n` random hexadecimal digits.
pub(super) fn random_hex(n: usize) -> String {
    let mut bytes = vec![0u8; n.div_ceil(2)];
    getrandom::fill(&mut bytes).expect("the system's random source");
    let hex = bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    });
    hex[..n].into()
}

/// Redeems a code once for a user token, checking the App's credentials,
/// the `redirect_uri` the code was sent to and the PKCE verifier.
pub(super) async fn access_token(
    State(oauth): State<Arc<Oauth>>,
    headers: header::HeaderMap,
    Form(params): Form<Params>,
) -> Response {
    let json = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("json"));
    let answer = |fields: &[(&str, &str)]| {
        if json {
            let map: serde_json::Map<String, serde_json::Value> = fields
                .iter()
                .map(|(k, v)| (k.to_string(), json!(v)))
                .collect();
            Json(map).into_response()
        } else {
            let mut form = reqwest::Url::parse("http://x/").unwrap();
            form.query_pairs_mut().extend_pairs(fields);
            let body = form.query().unwrap_or_default().to_owned();
            (
                [(header::CONTENT_TYPE, "application/x-www-form-urlencoded")],
                body,
            )
                .into_response()
        }
    };
    let refuse = |error: &str, description: &str| {
        answer(&[("error", error), ("error_description", description)])
    };
    let app_ok = oauth.app.as_ref().is_some_and(|app| {
        params.get("client_id") == Some(&app.client_id)
            && params.get("client_secret") == Some(&app.client_secret)
    });
    if !app_ok {
        return refuse(
            "incorrect_client_credentials",
            "The client_id and/or client_secret passed are incorrect.",
        );
    }
    // A code is redeemed once, whatever the outcome of its presentation.
    let code = params.get("code").map(String::as_str).unwrap_or_default();
    let Some(grant) = oauth.codes.lock().unwrap().remove(code) else {
        return refuse(
            "bad_verification_code",
            "The code passed is incorrect or expired.",
        );
    };
    if params
        .get("redirect_uri")
        .is_some_and(|r| *r != grant.redirect_uri)
    {
        return refuse(
            "redirect_uri_mismatch",
            "The redirect_uri MUST match the registered callback URL for this application.",
        );
    }
    if let Some(challenge) = &grant.challenge {
        let verifier = params.get("code_verifier").map(String::as_str);
        if verifier.map(sandcastle_core::pkce::s256).as_ref() != Some(challenge) {
            return refuse(
                "bad_verification_code",
                "The code passed is incorrect or expired.",
            );
        }
    }
    let token = format!("{TOKEN_PREFIX}{}", random_hex(36));
    oauth
        .tokens
        .lock()
        .unwrap()
        .insert(token.clone(), grant.login);
    answer(&[
        ("access_token", &token),
        ("token_type", "bearer"),
        ("scope", ""),
    ])
}

/// The stand's demo redirect page: what the authorization sent back.
pub(super) async fn demo_callback(Query(params): Query<Params>) -> Response {
    let shown = |name: &str| escape(params.get(name).map_or("", String::as_str));
    let body = if params.contains_key("error") {
        format!(
            "<p>error: <code id=\"error\">{}</code></p><p>error_description: <span id=\"error_description\">{}</span></p><p>state: <code id=\"state\">{}</code></p>",
            shown("error"),
            shown("error_description"),
            shown("state")
        )
    } else {
        format!(
            "<p>code: <code id=\"code\">{}</code></p><p>state: <code id=\"state\">{}</code></p>",
            shown("code"),
            shown("state")
        )
    };
    page(StatusCode::OK, "Sandcastle demo client", &body)
}
