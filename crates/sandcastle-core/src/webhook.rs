//! GitHub's webhook signature, as GitHub documents it: the header
//! `X-Hub-Signature-256` of a delivery is `sha256=` and the lowercase hex
//! HMAC-SHA256 of the exact bytes of its body under the webhook's secret.
//! The fake GitHub signs with [`signature`]; `serve` takes a delivery only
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
pub fn signature(secret: &[u8], body: &[u8]) -> String {
    let bytes = mac(secret, body).finalize().into_bytes();
    format!("sha256={}", crate::bundles::hex::encode(&bytes))
}

/// Whether `header` is the signature of `body` under `secret`, compared in
/// constant time; anything not of the form `sha256=<64 hex>` is not.
pub fn verifies(secret: &[u8], body: &[u8], header: &str) -> bool {
    let Some(hex) = header.strip_prefix("sha256=").filter(|h| h.len() == 64) else {
        return false;
    };
    let bytes: Option<Vec<u8>> = (0..64)
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect();
    bytes.is_some_and(|bytes| mac(secret, body).verify_slice(&bytes).is_ok())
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
    }
}
