//! The grants of `/oauth/token` that belong to the browser flow.

use std::collections::HashMap;

use axum::{http::StatusCode, response::Response};
use sandcastle_core::{pkce, refresh};
use serde_json::json;

use crate::auth::{Auth, issued, oauth_error};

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
