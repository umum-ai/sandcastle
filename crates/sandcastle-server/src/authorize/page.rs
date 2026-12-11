//! The pages of the browser flow and its redirects.

use axum::{
    http::{
        HeaderValue, StatusCode,
        header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, LOCATION},
    },
    response::{Html, IntoResponse, Response},
};

/// Escapes text for HTML, in content and in attribute values.
pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// A page of Sandcastle's own, which no other site may frame.
pub(super) fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body><h1>{title}</h1>{body}</body></html>"
    );
    (
        status,
        [
            (CACHE_CONTROL, "no-store"),
            (axum::http::header::X_FRAME_OPTIONS, "DENY"),
            (
                CONTENT_SECURITY_POLICY,
                "frame-ancestors 'none'; default-src 'none'; style-src 'unsafe-inline'",
            ),
            (axum::http::header::REFERRER_POLICY, "no-referrer"),
        ],
        Html(html),
    )
        .into_response()
}

/// Sandcastle's error page: the browser is sent nowhere.
pub(super) fn error_page(message: &str) -> Response {
    let body = format!("<p>{}</p>", escape(message));
    page(StatusCode::BAD_REQUEST, "Authorization refused", &body)
}

/// A redirect of the browser to `url`.
pub(super) fn redirect(url: &str) -> Response {
    HeaderValue::from_str(url).map_or_else(
        |_| error_page("the redirect URI is not a valid URL"),
        |url| (StatusCode::SEE_OTHER, [(LOCATION, url)]).into_response(),
    )
}

/// The browser back at the client's `redirect_uri` with `fields` and the
/// client's `state`.
pub(super) fn to_client(
    redirect_uri: &str,
    state: Option<&str>,
    fields: &[(&str, &str)],
) -> Response {
    let Ok(mut url) = url::Url::parse(redirect_uri) else {
        return error_page("the redirect URI is not a valid URL");
    };
    {
        let mut query = url.query_pairs_mut();
        query.extend_pairs(fields);
        if let Some(state) = state {
            query.append_pair("state", state);
        }
    }
    redirect(url.as_str())
}

/// An OAuth error at the client's `redirect_uri`, with its `state`.
pub(super) fn client_error(
    redirect_uri: &str,
    state: Option<&str>,
    error: &str,
    description: &str,
) -> Response {
    let fields = [("error", error), ("error_description", description)];
    to_client(redirect_uri, state, &fields)
}
