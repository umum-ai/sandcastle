//! The local page that hands GitHub the App's manifest, and the return of
//! the browser with the code.

use std::{collections::HashMap, fmt::Write as _};

use axum::{
    extract::Query,
    http::{StatusCode, header},
    response::{Html, IntoResponse},
    routing::get,
};
use sandcastle_core::webhook::{ISSUE_COMMENT, PULL_REQUEST};
use sandcastle_github::installations::app_permissions;
use sandcastle_local::fake_github::escape;
use sandcastle_server::{CLI_CALLBACK_PATH, GITHUB_CALLBACK_PATH, WEBHOOK_PATH};
use serde_json::{Value, json};
use tokio::net::TcpListener;

use super::{super::loopback::until, GitHub};

/// The manifest of the App `name` of the instance at `public`, GitHub
/// sending the browser back to this command at `here`. The App is private:
/// installed on its owner's repositories alone.
pub(super) fn manifest(name: &str, public: &str, here: &str) -> Value {
    json!({
        "name": name,
        "url": public,
        "hook_attributes": {"url": format!("{public}{WEBHOOK_PATH}"), "active": true},
        "redirect_url": format!("{here}{CLI_CALLBACK_PATH}"),
        "callback_urls": [format!("{public}{GITHUB_CALLBACK_PATH}")],
        "public": false,
        "default_events": [ISSUE_COMMENT, PULL_REQUEST],
        "default_permissions": app_permissions(),
    })
}

/// The page whose form posts `manifest` to GitHub, with `state` for the
/// return to carry.
pub(super) fn page(github: &GitHub, name: &str, manifest: &Value, state: &str) -> String {
    let mut to = github.apps(&["new"]);
    to.query_pairs_mut().append_pair("state", state);
    let permissions = app_permissions()
        .iter()
        .fold(String::new(), |mut out, (name, level)| {
            let _ = write!(out, "<li>{name}: {level}</li>");
            out
        });
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Create the GitHub App</title></head>\
         <body><h1>Create the GitHub App {}</h1>\
         <p>GitHub shows the App and asks to confirm it. It may:</p><ul>{permissions}</ul>\
         <form method=\"post\" action=\"{}\"><input type=\"hidden\" name=\"manifest\" value=\"{}\">\
         <button>Go on to {}</button></form></body></html>",
        escape(name),
        escape(to.as_str()),
        escape(&manifest.to_string()),
        escape(&github.web),
    )
}

/// Serves `page` at `path`, which only whoever was given it knows, until the
/// browser returns from GitHub: the code of the first return, or why it
/// brought none. The browser is told before the command goes on.
pub(super) async fn returned(
    listener: TcpListener,
    path: &str,
    page: String,
    state: String,
) -> Result<String, String> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let back = move |Query(params): Query<HashMap<String, String>>| {
        let code = code(&params, &state);
        let told = code.as_ref().map_or_else(
            |why| (StatusCode::BAD_REQUEST, format!("Sandcastle: {why}\n")),
            |_| {
                let on = "Sandcastle: the App's creation goes on in the terminal; this window can be closed.\n";
                (StatusCode::OK, on.to_owned())
            },
        );
        let _ = tx.try_send(code);
        std::future::ready(told)
    };
    let local = move || {
        let no_store = [(header::CACHE_CONTROL, "no-store")];
        std::future::ready((no_store, Html(page.clone())).into_response())
    };
    let app = axum::Router::new()
        .route(path, get(local))
        .route(CLI_CALLBACK_PATH, get(back));
    let first = until(listener, app, rx.recv()).await;
    first.unwrap_or_else(|| Err("the loopback listener stopped".to_owned()))
}

/// The code a return of the browser brings, with this run's `state`.
fn code(params: &HashMap<String, String>, state: &str) -> Result<String, String> {
    if params.get("state").map(String::as_str) != Some(state) {
        let why =
            "the browser came back with a state that is not this run's: its code was not exchanged";
        return Err(why.to_owned());
    }
    let code = params.get("code").filter(|code| !code.is_empty());
    code.cloned()
        .ok_or_else(|| "GitHub sent the browser back without a code".to_owned())
}
