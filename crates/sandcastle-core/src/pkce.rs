//! PKCE (RFC 7636, method S256) and the random values used in browser
//! authorization, including verifiers, states, codes and ids.

use sha2::{Digest, Sha256};

/// 32 random bytes, base64url without padding (43 characters): a verifier,
/// a state, a code or an id no one can guess.
///
/// # Panics
///
/// When the system's random source fails.
#[must_use]
pub fn random() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the system's random source");
    base64url(&bytes)
}

/// The S256 challenge of `verifier`: base64url(SHA-256(verifier)).
#[must_use]
pub fn s256(verifier: &str) -> String {
    base64url(&Sha256::digest(verifier.as_bytes()))
}

/// A verifier as RFC 7636 §4.1 allows it: 43 to 128 unreserved characters.
#[must_use]
pub fn valid_verifier(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._~".contains(&c))
}

/// An S256 challenge as it can be: 43 base64url characters.
#[must_use]
pub fn valid_challenge(challenge: &str) -> bool {
    challenge.len() == 43
        && challenge
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

/// Base64url without padding (RFC 4648 §5).
#[must_use]
pub fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_challenge_is_base64url_of_the_sha256_of_the_verifier() {
        // as `openssl dgst -sha256 -binary | base64 | tr '+/' '-_'` has it, unpadded
        let verifier = "dBjftJeZ4CK-1gW6nSFwmh8XqFh3EY3nScA-jZ2GZs8";
        assert_eq!(
            s256(verifier),
            "BF_OitE8KMYRdY-5Rvm9sczMmjs7LBspbE79QNvFF1c"
        );
        assert!(valid_verifier(verifier) && valid_challenge(&s256(verifier)));
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn verifiers_and_challenges_of_another_form_are_not_valid() {
        let random = random();
        assert!(valid_verifier(&random) && valid_challenge(&random));
        assert_ne!(random, super::random());
        for bad in [
            "short",
            &"a".repeat(42),
            &"a".repeat(129),
            &format!("{}+", "a".repeat(42)),
        ] {
            assert!(!valid_verifier(bad), "{bad}");
        }
        assert!(valid_verifier(&"a~.".repeat(42)));
        for bad in [
            "short",
            &"a".repeat(44),
            &format!("{}=", "a".repeat(42)),
            &"a.".repeat(21),
        ] {
            assert!(!valid_challenge(bad), "{bad}");
        }
    }
}
