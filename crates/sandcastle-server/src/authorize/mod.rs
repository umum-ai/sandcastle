//! The browser flow of PRD §11.2 for public clients, pre-registered or
//! identified by the URL of their Client ID Metadata Document: OAuth 2.1
//! authorization code with PKCE (S256) at `/authorize`, Sandcastle's own
//! consent page, the GitHub App's user authorization as the upstream leg
//! (with PKCE and a state of its own) and its callback at
//! `/oauth/callback`, the redemption of the code at `/oauth/token` and the
//! rotation of its refresh tokens there.
//!
//! A pending authorization (10 minutes) and a code (5 minutes, on the
//! injected clock) live in memory; refresh tokens live in the Store
//! (`sandcastle_core::refresh`). A pending authorization is bound to the
//! browser that opened it by a cookie and is used once: by the consent, then
//! by the callback. Every GitHub code and token is dropped where it was
//! used: never stored, logged or echoed.

use std::collections::HashMap;

use sandcastle_core::config::Client;

use crate::{CLI_CLIENT_ID, GITHUB_CALLBACK_PATH, auth::Auth};

mod browser;
mod page;
mod params;
mod token;

pub use browser::{authorize, callback, consent};
pub use token::{redeem, rotate};

use params::{checked, cli_callback};

/// How long a pending authorization and a code live, in seconds.
const PENDING_LIFETIME: u64 = 600;
const CODE_LIFETIME: u64 = 300;
/// The cookie that binds a pending authorization to its browser.
const COOKIE_NAME: &str = "sandcastle_browser";
/// How long the fetch of a client's metadata document may take, body
/// included, on the injected clock.
pub const DOCUMENT_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

/// The pending authorizations, by their id (before the consent) or by the
/// upstream state (after it), and the codes not redeemed yet.
#[derive(Default)]
pub struct Flow {
    pending: HashMap<String, Pending>,
    codes: HashMap<String, Code>,
}

struct Pending {
    /// The value of its browser's cookie.
    browser: String,
    client: String,
    redirect_uri: String,
    state: Option<String>,
    challenge: String,
    expires: u64,
    /// The upstream leg's verifier, once the consent sent the browser to
    /// GitHub.
    upstream: Option<String>,
}

struct Code {
    client: String,
    redirect_uri: String,
    challenge: String,
    account: String,
    expires: u64,
}

impl Flow {
    /// Drops what has expired, so abandoned authorizations do not pile up.
    fn prune(&mut self, now: u64) {
        self.pending.retain(|_, p| p.expires > now);
        self.codes.retain(|_, c| c.expires > now);
    }

    /// Takes the pending authorization `key` of the stage `upstream` (before
    /// or after the consent) when `browser` is its browser's and it has not
    /// expired; else leaves it as it is.
    fn take(
        &mut self,
        key: &str,
        browser: Option<&str>,
        upstream: bool,
        now: u64,
    ) -> Option<Pending> {
        let pending = self.pending.get(key)?;
        let ours = Some(pending.browser.as_str()) == browser
            && pending.upstream.is_some() == upstream
            && pending.expires > now;
        ours.then(|| self.pending.remove(key))?
    }
}

impl Auth {
    fn now(&self) -> u64 {
        self.ops.clock.now().as_secs()
    }

    fn say(&self, line: &str) {
        (self.ops.say)(line);
    }

    fn client(&self, id: &str) -> Option<&Client> {
        self.ops.settings.clients.iter().find(|c| c.id == id)
    }

    /// The client `id` as the consent page shows it (its name, and what
    /// follows the name in parentheses), when it may use `redirect_uri`;
    /// else the error page's message. An `http://` or `https://` id is the
    /// URL of the client's metadata document, even where `clients` lists
    /// the same string; the CLI's id is built in; any other id is looked up
    /// in `clients`.
    async fn resolve(
        &self,
        id: &str,
        redirect_uri: Option<&str>,
    ) -> Result<(String, String), String> {
        if id.starts_with("https://") || id.starts_with("http://") {
            return self.document(id, redirect_uri).await;
        }
        if id == CLI_CLIENT_ID {
            redirect_uri
                .filter(|r| cli_callback(r))
                .ok_or("the Sandcastle CLI's redirect URI is its loopback callback: http://127.0.0.1:<port>/callback or http://[::1]:<port>/callback")?;
            return Ok((
                "Sandcastle CLI".into(),
                "the command-line client built into Sandcastle".into(),
            ));
        }
        let client = self
            .client(id)
            .ok_or("the client is not known to this Sandcastle")?;
        redirect_uri
            .filter(|r| client.redirect_uris.iter().any(|u| u == r))
            .ok_or("the redirect URI is not one the client registered")?;
        Ok((client.name.clone(), client.id.clone()))
    }

    /// The client whose metadata document is at `url`, fetched within
    /// [`DOCUMENT_DEADLINE`] and checked: shown by its `client_name` (else
    /// its URL) and the host of its URL.
    async fn document(
        &self,
        url: &str,
        redirect_uri: Option<&str>,
    ) -> Result<(String, String), String> {
        let refuse = |why: String| {
            self.say(&format!("client metadata document {url}: {why}"));
            Err(why)
        };
        if url.starts_with("http://") && !self.ops.settings.allow_http_client_ids {
            return refuse("this Sandcastle accepts only https:// client ids".into());
        }
        let Some(host) = url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
        else {
            return refuse("the client id is not a valid URL".into());
        };
        let fetched = tokio::select! {
            biased;
            body = self.ops.documents.fetch(url) => Some(body),
            () = self.ops.clock.sleep(DOCUMENT_DEADLINE) => None,
        };
        let body = match fetched {
            Some(Ok(body)) => body,
            Some(Err(e)) => {
                return refuse(format!(
                    "the client's metadata document could not be fetched: {e:#}"
                ));
            }
            None => {
                return refuse(format!(
                    "the client's metadata document did not arrive within {}s",
                    DOCUMENT_DEADLINE.as_secs()
                ));
            }
        };
        match checked(&body, url, redirect_uri) {
            Ok(name) => Ok((
                name.unwrap_or_else(|| url.into()),
                format!("described at {host}"),
            )),
            Err(why) => refuse(why.into()),
        }
    }

    fn callback(&self) -> String {
        format!("{}{GITHUB_CALLBACK_PATH}", self.url())
    }

    fn flow(&self) -> std::sync::MutexGuard<'_, Flow> {
        self.flow
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
