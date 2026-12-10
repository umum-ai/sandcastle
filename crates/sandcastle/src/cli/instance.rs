//! The instance URL as the CLI calls and keys it, and the check of any URL
//! the CLI sends a credential to.

use url::Url;

/// The instance URL `given` as the CLI calls and keys it: `https`, or
/// `http` to a loopback address (`127.0.0.0/8`, `[::1]`); no query,
/// fragment or user; without a trailing slash.
///
/// # Errors
///
/// A text saying why `given` is refused: not a URL, plain `http` to an address
/// that is not loopback, another scheme, or a query, fragment or user.
pub fn instance_url(given: &str) -> Result<String, String> {
    checked_url("instance", given)
}

/// [`instance_url`], of `what`'s URL.
pub(super) fn checked_url(what: &str, given: &str) -> Result<String, String> {
    let url = Url::parse(given).map_err(|e| format!("the {what} URL {given} is not a URL: {e}"))?;
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        "http" => {
            return Err(format!(
                "refusing the {what} URL {given}: plain http carries tokens only to a loopback address (127.0.0.1, [::1]); use https"
            ));
        }
        _ => return Err(format!("the {what} URL {given} is not http(s)")),
    }
    if url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(format!(
            "the {what} URL {given} has a query, a fragment or a user: it has none of them"
        ));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

#[cfg(test)]
mod tests {
    use super::instance_url;

    #[test]
    fn an_instance_url_is_https_or_http_to_loopback_without_a_query() {
        for (given, kept) in [
            ("https://sandcastle.example/", "https://sandcastle.example"),
            ("https://example.com/a/b/", "https://example.com/a/b"),
            ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("http://127.1.2.3:8080/x", "http://127.1.2.3:8080/x"),
            ("http://[::1]:80/", "http://[::1]"),
        ] {
            assert_eq!(instance_url(given).as_deref(), Ok(kept), "{given}");
        }
        for refused in [
            "http://sandcastle.example",
            "http://localhost:8080",
            "http://10.0.0.1",
            "ftp://127.0.0.1",
            "https://example.com/?a=1",
            "https://example.com/#a",
            "https://user:pass@example.com",
            "example.com",
        ] {
            assert!(instance_url(refused).is_err(), "{refused}");
        }
    }
}
