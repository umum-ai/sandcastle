//! The Google Cloud stand's mode: the stand's credential, which its
//! controls and forms require, and the demo accounts' tokens of its own.

use std::sync::Arc;

use anyhow::{Context, ensure};
use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use base64::Engine;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::{BOTS, USERS};

/// The stand's credential and the demo accounts' tokens.
pub struct Stand {
    /// The password of HTTP Basic (any user name) the `/_stand/` routes, the
    /// sign-in form and the issues' and PRs' pages require.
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

/// Whether `path` is a control or a form of the stand: a `/_stand/` route,
/// the sign-in form, an issue's or a PR's page (`/{owner}/{repo}/issues|pull/{n}`).
fn gated(path: &str) -> bool {
    let parts: Vec<_> = path.split('/').collect();
    path.starts_with("/_stand/")
        || path == "/login/oauth/authorize"
        || (parts.len() == 5 && ["issues", "pull"].contains(&parts[3]))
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

/// The SHA-256 of the stand's credential, the state of [`gate`].
pub(super) fn digest(stand: &Stand) -> Arc<[u8]> {
    Sha256::digest(stand.credential.as_bytes()).to_vec().into()
}

/// The gate of the stand's controls and forms: without the credential, 401
/// with the Basic challenge.
pub(super) async fn gate(
    State(digest): State<Arc<[u8]>>,
    request: Request,
    next: Next,
) -> Response {
    if !gated(request.uri().path()) || authorized(request.headers(), &digest) {
        return next.run(request).await;
    }
    let challenge = [(
        header::WWW_AUTHENTICATE,
        r#"Basic realm="sandcastle-stand""#,
    )];
    (
        StatusCode::UNAUTHORIZED,
        challenge,
        "the stand's credential is required\n",
    )
        .into_response()
}
