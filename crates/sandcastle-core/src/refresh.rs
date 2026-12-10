//! The rotating refresh tokens of the browser flow (PRD §11.2), kept in the
//! Store so that they outlive a restart of `serve`.
//!
//! A token is stored only as the key of its record, `refresh/<SHA-256 of the
//! token>`: nothing stored lets anyone present it. Using one up is the delete
//! of its record, conditional on the generation read, so of two presentations
//! at once one wins.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    pkce,
    store::{Store, StoreError},
};

// shortcut: a record never presented again stays after its expiry; sweep `refresh/` in the reconciler pass once their count matters.
pub const REFRESH: &str = "refresh/";
/// How long a refresh token lives from its own issue, in seconds (30 days).
pub const LIFETIME: u64 = 30 * 24 * 3600;

#[derive(Serialize, Deserialize)]
pub(crate) struct Record {
    client: String,
    account: String,
    expires: u64,
}

fn key(token: &str) -> String {
    format!(
        "{REFRESH}{}",
        pkce::base64url(&Sha256::digest(token.as_bytes()))
    )
}

/// Issues a refresh token of `client` for `account` at `now` (seconds).
///
/// # Panics
///
/// When the record does not serialize, which no record fails to do.
///
/// # Errors
///
/// When the Store fails.
pub fn issue(
    store: &dyn Store,
    now: u64,
    client: &str,
    account: &str,
) -> Result<String, StoreError> {
    let token = pkce::random();
    let record = Record {
        client: client.into(),
        account: account.into(),
        expires: now + LIFETIME,
    };
    let value = serde_json::to_vec(&record).expect("a record serializes");
    store.put(&key(&token), &value, 0)?;
    Ok(token)
}

/// Uses up `token`, presented by `client` at `now`, for a new token of the
/// same client and account.
///
/// Or why it is refused: unknown, expired or used, another client's, or its
/// account no longer `allowed`. A refused presentation uses nothing up (an
/// expired record is dropped, as it is refused for ever anyway). The new
/// record is written before the presented one is used up, so a failing Store
/// leaves the presented token good.
///
/// # Errors
///
/// When the Store fails or the record does not parse. A refusal is not an
/// error: it is the inner `Err`.
pub fn rotate(
    store: &dyn Store,
    now: u64,
    token: &str,
    client: &str,
    allowed: impl Fn(&str) -> bool,
) -> Result<Result<(String, String), &'static str>, StoreError> {
    const GONE: &str = "the refresh token is unknown, expired or already used";
    let key = key(token);
    let Some(read) = store.get(&key)? else {
        return Ok(Err(GONE));
    };
    let record: Record =
        serde_json::from_slice(&read.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    if record.expires <= now {
        let _ = store.delete(&key, read.generation);
        return Ok(Err(GONE));
    }
    if record.client != client {
        return Ok(Err("the refresh token was issued to another client"));
    }
    if !allowed(&record.account) {
        return Ok(Err("the account is no longer allowed on this instance"));
    }
    let new = issue(store, now, client, &record.account)?;
    let used = store.delete(&key, read.generation);
    if used.is_err() {
        // the new token is given to nobody: drop its record (a failure leaves
        // a record nobody can present)
        let new = self::key(&new);
        if let Ok(Some(r)) = store.get(&new) {
            let _ = store.delete(&new, r.generation);
        }
    }
    match used {
        Ok(()) => Ok(Ok((record.account, new))),
        // another presentation used it up first
        Err(StoreError::Conflict(_)) => Ok(Err(GONE)),
        Err(e) => Err(e),
    }
}
