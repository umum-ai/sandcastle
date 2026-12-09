//! The HTML pages the fake serves, and the escaping of their text.

use std::fmt::Write as _;

use axum::{
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
};

/// Escapes text for HTML, in content and in attribute values.
#[must_use]
pub fn escape(text: &str) -> String {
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

/// `[text](url)` of `url` an `http://` or `https://` one, as a link; the
/// rest of `text`, and any other `[…](…)`, escaped text. shortcut: no other
/// Markdown, no `)` in a URL.
pub(super) fn with_links(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        out.push_str(&escape(&rest[..open]));
        let tail = &rest[open + 1..];
        let link = tail.split_once("](").and_then(|(label, after)| {
            let (url, after) = after.split_once(')')?;
            let safe = url.starts_with("http://") || url.starts_with("https://");
            (safe && !label.contains('[') && !url.contains(char::is_whitespace))
                .then_some((label, url, after))
        });
        if let Some((label, url, after)) = link {
            let _ = write!(out, "<a href=\"{}\">{}</a>", escape(url), escape(label));
            rest = after;
        } else {
            out.push('[');
            rest = tail;
        }
    }
    out.push_str(&escape(rest));
    out
}

pub(super) fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body><h1>{title}</h1>{body}</body></html>"
    );
    (status, [(header::CACHE_CONTROL, "no-store")], Html(html)).into_response()
}
