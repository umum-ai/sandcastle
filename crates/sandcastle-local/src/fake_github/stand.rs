//! The Google Cloud stand's mode: the stand's credential, which its
//! controls and forms require, and the demo accounts' tokens of its own.

use std::sync::Arc;

use anyhow::{Context, ensure};
use axum::{
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use base64::Engine;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::{BOTS, USERS, git::hex};

/// The stand's credential and the demo accounts' tokens.
pub struct Stand {
    /// What the `/_stand/` routes, the sign-in form, an App's creation page
    /// and the issues' and PRs' pages require: the password of HTTP Basic
    /// (any user name), or [`ENTRY`] of the link a browser opens first.
    pub credential: String,
    /// `(login, token)` of each demo account or bot, in place of the fixed
    /// tokens of [`USERS`] and [`BOTS`].
    pub tokens: Vec<(String, String)>,
}

impl Stand {
    /// The stand of `credential` and of a tokens file's text, `<login>
    /// <token>` per line, each login a demo account's or bot's.
    ///
    /// # Errors
    ///
    /// A line that is no such pair.
    pub fn new(credential: String, tokens: &str) -> anyhow::Result<Self> {
        let tokens = tokens
            .lines()
            .map(|line| {
                let pair = line.split_once(' ').filter(|(login, token)| {
                    !token.is_empty() && USERS.iter().chain(&BOTS).any(|(l, _)| l == login)
                });
                let (login, token) = pair.context("a tokens line is no `<demo login> <token>`")?;
                Ok((login.to_owned(), token.to_owned()))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        ensure!(!credential.is_empty(), "the stand's credential is empty");
        Ok(Self { credential, tokens })
    }
}

/// The query parameter of a page's link that lets a browser in: the stand's
/// credential.
pub const ENTRY: &str = "stand";

/// Whether `path` is a control, a form or a page of the stand: a `/_stand/`
/// route, the sign-in form, an App's creation page, a repository's issues,
/// an issue's or a PR's page (`/{owner}/{repo}/issues|pull/{n}`).
fn gated(path: &str) -> bool {
    let parts: Vec<_> = path.split('/').skip(1).collect();
    path.starts_with("/_stand/")
        || path == "/login/oauth/authorize"
        || matches!(
            parts[..],
            [_, _, "issues"] | [_, _, "issues" | "pull", _] | ["settings", "apps", ..]
        )
        || matches!(parts[..], ["organizations", _, "settings", "apps", ..])
}

/// Whether the request's `Authorization: Basic` password (after the first
/// colon) is the credential of SHA-256 `digest`, compared in constant time.
fn authorized(headers: &HeaderMap, digest: &[u8]) -> bool {
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
        .and_then(|(_, encoded)| {
            base64::engine::general_purpose::STANDARD
                .decode(encoded.trim())
                .ok()
        });
    given.is_some_and(|given| {
        let colon = given.iter().position(|&b| b == b':');
        let pass = colon.map_or(&given[..0], |colon| &given[colon + 1..]);
        Sha256::digest(pass).ct_eq(digest).into()
    })
}

/// The cookie's value: the credential's SHA-256 in hex, which only a holder
/// of the credential was given.
fn cookie(digest: &[u8]) -> String {
    hex(digest)
}

/// Whether the request carries the cookie [`let_in`] set.
fn entered(headers: &HeaderMap, digest: &[u8]) -> bool {
    let cookies = headers.get_all(header::COOKIE).iter();
    cookies
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .any(|(name, value)| {
            name == ENTRY && value.as_bytes().ct_eq(cookie(digest).as_bytes()).into()
        })
}

/// A browser's entry: the request's address without its [`ENTRY`]
/// parameter, when that one is the credential.
fn entry(uri: &Uri, digest: &[u8]) -> Option<String> {
    let url = reqwest::Url::parse("http://stand/").ok()?;
    let mut url = url.join(uri.path_and_query()?.as_str()).ok()?;
    let (given, rest): (Vec<_>, Vec<_>) =
        (url.query_pairs().into_owned()).partition(|(name, _)| name == ENTRY);
    let [(_, given)] = &given[..] else {
        return None;
    };
    if !bool::from(Sha256::digest(given).ct_eq(digest)) {
        return None;
    }
    url.set_query(None);
    if !rest.is_empty() {
        url.query_pairs_mut().extend_pairs(rest);
    }
    let query = url.query().map_or_else(String::new, |q| format!("?{q}"));
    Some(format!("{}{query}", url.path()))
}

/// Back to `address` with the cookie that keeps the browser in: no link it
/// follows carries the credential. `SameSite=None`, since the App's creation
/// page is reached by a form another site posts (the CLI's local page).
fn let_in(address: &str, digest: &[u8]) -> Response {
    let cookie = format!(
        "{ENTRY}={}; Path=/; Secure; HttpOnly; SameSite=None",
        cookie(digest)
    );
    (
        StatusCode::SEE_OTHER,
        [
            (header::LOCATION, address.to_owned()),
            (header::SET_COOKIE, cookie),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
    )
        .into_response()
}

/// The SHA-256 of the stand's credential, the state of [`gate`].
pub(super) fn digest(stand: &Stand) -> Arc<[u8]> {
    Sha256::digest(stand.credential.as_bytes()).to_vec().into()
}

/// The gate of the stand's controls, forms and pages: the credential as the
/// password of HTTP Basic (a script's), or a browser's, as [`ENTRY`] of the
/// link the stand's start printed and then as the cookie that link leaves.
/// Without any, 403: a 401 carries a challenge, which makes a browser prompt.
pub(super) async fn gate(
    State(digest): State<Arc<[u8]>>,
    request: Request,
    next: Next,
) -> Response {
    if !gated(request.uri().path()) {
        return next.run(request).await;
    }
    if request.method() == Method::GET
        && let Some(address) = entry(request.uri(), &digest)
    {
        return let_in(&address, &digest);
    }
    if authorized(request.headers(), &digest) || entered(request.headers(), &digest) {
        return next.run(request).await;
    }
    (
        StatusCode::FORBIDDEN,
        "open a page by the link the stand's start printed, or give the stand's credential\n",
    )
        .into_response()
}
