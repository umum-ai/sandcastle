//! GitHub's webhook signature, as GitHub documents it.
//!
//! The header `X-Hub-Signature-256` of a delivery is `sha256=` and the
//! lowercase hex HMAC-SHA256 of the exact bytes of its body under the
//! webhook's secret. The fake GitHub signs with [`signature`]; `serve` takes a delivery only
//! when [`verifies`] holds (PRD §11.2).

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

/// The headers of a delivery: its signature, its event (`issue_comment`)
/// and its id (a GUID per delivery).
pub const SIGNATURE_HEADER: &str = "x-hub-signature-256";
pub const EVENT_HEADER: &str = "x-github-event";
pub const DELIVERY_HEADER: &str = "x-github-delivery";

fn mac(secret: &[u8], body: &[u8]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC takes a key of any length");
    mac.update(body);
    mac
}

/// The value of `X-Hub-Signature-256` for `body` under `secret`.
#[must_use]
pub fn signature(secret: &[u8], body: &[u8]) -> String {
    let bytes = mac(secret, body).finalize().into_bytes();
    format!("sha256={}", crate::bundles::hex::encode(&bytes))
}

/// Whether `header` is the signature of `body` under `secret`, compared in
/// constant time; anything not of the form `sha256=<64 hex>` is not.
#[must_use]
pub fn verifies(secret: &[u8], body: &[u8], header: &str) -> bool {
    let Some(hex) = header
        .strip_prefix("sha256=")
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
    else {
        return false;
    };
    let bytes: Option<Vec<u8>> = (0..64)
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect();
    bytes.is_some_and(|bytes| mac(secret, body).verify_slice(&bytes).is_ok())
}

/// The value of [`EVENT_HEADER`] of a comment's delivery.
pub const ISSUE_COMMENT: &str = "issue_comment";

/// The part of an `issue_comment` delivery's body that commands by comment
/// read (GitHub's webhook payload; every other field is ignored).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct IssueComment {
    /// `created`, `edited` or `deleted`.
    pub action: String,
    pub issue: Issue,
    pub comment: Comment,
    pub repository: Repository,
    pub sender: Account,
}

/// The value of [`EVENT_HEADER`] of a pull request's delivery.
pub const PULL_REQUEST: &str = "pull_request";

/// The part of a `pull_request` delivery's body that the roots read
/// (GitHub's webhook payload; every other field is ignored, the PR's base
/// and files are read from GitHub).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct PullRequest {
    /// `opened`, `synchronize`, `closed`, …
    pub action: String,
    pub number: u64,
    pub pull_request: PullRequestBody,
    pub repository: Repository,
    pub sender: Account,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct PullRequestBody {
    pub head: Head,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Head {
    /// The head commit the delivery was sent for.
    pub sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Issue {
    pub number: u64,
    /// Set only when the issue is a pull request.
    #[serde(default)]
    pub pull_request: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Comment {
    pub id: u64,
    pub body: String,
    pub user: Account,
    /// When GitHub created it, RFC 3339 UTC to the second: the command's
    /// `issued_at`.
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Repository {
    /// `owner/repo`.
    pub full_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Account {
    pub login: String,
    /// `User`, `Bot` or `Organization`.
    #[serde(rename = "type")]
    pub kind: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GitHub's own example ("Validating webhook deliveries").
    const SECRET: &[u8] = b"It's a Secret to Everybody";
    const BODY: &[u8] = b"Hello, World!";
    const SIGNED: &str = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";

    #[test]
    fn the_signature_is_githubs_and_only_it_verifies() {
        assert_eq!(signature(SECRET, BODY), SIGNED);
        assert!(verifies(SECRET, BODY, SIGNED));
        assert!(verifies(
            SECRET,
            BODY,
            &SIGNED.to_uppercase().replace("SHA256=", "sha256=")
        ));
        assert!(!verifies(b"another secret", BODY, SIGNED));
        assert!(!verifies(SECRET, b"Hello, World! ", SIGNED));
        assert!(!verifies(SECRET, BODY, &SIGNED.replace("sha256=", "sha1=")));
        assert!(!verifies(SECRET, BODY, &SIGNED[..SIGNED.len() - 2]));
        assert!(!verifies(SECRET, BODY, ""));
        // A byte below 16 written `+f` for `0f` is the same byte to
        // `from_str_radix`, and still not a signature.
        // a signature has a `0` at an even place within a few bodies
        let (signed, body) = (0..64)
            .map(|n| format!("Hello, World!{}", " ".repeat(n)))
            .map(|body| (signature(SECRET, body.as_bytes()), body))
            .find(|(signed, _)| (7..71).step_by(2).any(|i| &signed[i..=i] == "0"))
            .unwrap();
        let at = (7..71)
            .step_by(2)
            .find(|i| &signed[*i..=*i] == "0")
            .unwrap();
        let plus = format!("{}+{}", &signed[..at], &signed[at + 1..]);
        assert!(verifies(SECRET, body.as_bytes(), &signed));
        assert!(!verifies(SECRET, body.as_bytes(), &plus));
    }
}
