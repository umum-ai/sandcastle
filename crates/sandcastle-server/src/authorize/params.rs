//! The request's parameters and the checks of a client's identity.

use std::collections::{HashMap, HashSet};

use sandcastle_core::providers::DOCUMENT_LIMIT;
use serde_json::Value;

use crate::CLI_CALLBACK_PATH;

/// The request's parameters, each once: a repeated one is in `repeated`.
pub(super) struct Params {
    values: HashMap<String, String>,
    pub(super) repeated: HashSet<String>,
}

impl Params {
    pub(super) fn new(fields: Vec<(String, String)>) -> Self {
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

    pub(super) fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    /// The value of `name` when it is given once and not empty.
    pub(super) fn once(&self, name: &str) -> Option<&str> {
        self.get(name)
            .filter(|v| !v.is_empty() && !self.repeated.contains(name))
    }
}

/// The `client_name` of the metadata document `body` when it is the
/// document of the public client `url` and lists `redirect_uri`; else why
/// it cannot be used.
pub(super) fn checked(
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
pub(super) fn cli_callback(uri: &str) -> bool {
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
