//! The bearer of a REST call, the token endpoint and the two logins.

use std::{collections::HashMap, io::Write, net::Ipv4Addr};

use reqwest::header::CONTENT_TYPE;
use sandcastle_core::pkce;
use sandcastle_server::{
    CLI_CALLBACK_PATH, CLI_CLIENT_ID,
    auth::{ACCESS_TOKEN, AUTHORIZATION_CODE, REFRESH_TOKEN, TOKEN_EXCHANGE},
};
use serde::Deserialize;

use super::{
    Context, Failure, Res,
    at::At,
    output, said,
    tokens::{Stored, Tokens},
};

/// A stored access token this close to its expiry, in seconds, is renewed
/// before it is used, when a refresh token is stored with it.
const MARGIN: u64 = 60;

/// The tokens `POST /oauth/token` issues.
#[derive(Deserialize)]
struct Issued {
    access_token: String,
    expires_in: u64,
    refresh_token: Option<String>,
}

/// The error of the token endpoint (RFC 6749 §5.2).
#[derive(Deserialize)]
struct OAuthError {
    error: String,
    #[serde(default)]
    error_description: String,
}

impl At {
    /// `SANDCASTLE_TOKEN`, else the stored access token, renewed first with
    /// the stored refresh token when it has expired (the rotated pair kept).
    pub(super) async fn bearer(&self, cx: &Context) -> Res<String> {
        if let Some(token) = cx.var("SANDCASTLE_TOKEN") {
            return Ok(token.to_owned());
        }
        let tokens = Tokens::of(cx)?;
        // the stand's wrappers name their own login script
        let login = cx.var("SANDCASTLE_LOGIN").map_or_else(
            || format!("run `sandcastle login --url {}`", self.base),
            |script| format!("run `{script}`"),
        );
        let Some(stored) = tokens.load(&self.base)? else {
            return Err(said(format!(
                "no token for {}: {login} (or set SANDCASTLE_TOKEN)",
                self.base
            )));
        };
        let now = cx.clock.now().as_secs();
        // renewed a little early when it can be; else used up to its expiry
        let margin = stored.refresh_token.as_ref().map_or(0, |_| MARGIN);
        if now + margin < stored.expires_at {
            return Ok(stored.access_token);
        }
        let Some(refresh) = &stored.refresh_token else {
            return Err(said(format!(
                "the stored token for {} has expired: {login} again",
                self.base
            )));
        };
        let form = [
            ("grant_type", REFRESH_TOKEN),
            ("refresh_token", refresh),
            ("client_id", CLI_CLIENT_ID),
        ];
        match self.token(&form, now).await {
            Ok(renewed) => {
                tokens.save(&renewed)?;
                Ok(renewed.access_token)
            }
            Err(why) => Err(said(format!(
                "the stored token for {} has expired and could not be renewed ({why}): {login} again",
                self.base
            ))),
        }
    }

    /// `POST /oauth/token` with `form`, at `now`: the tokens issued, or the
    /// OAuth error as a refusal.
    async fn token(&self, form: &[(&str, &str)], now: u64) -> Res<Stored> {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let request = self
            .http
            .post(self.endpoint(&["oauth", "token"]))
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body);
        let (status, body) = self.send(request).await?;
        if status.is_success() {
            let issued: Issued =
                serde_json::from_slice(&body).map_err(|_| self.odd(status, b"(not a token)"))?;
            return Ok(Stored {
                url: self.base.clone(),
                access_token: issued.access_token,
                expires_at: now + issued.expires_in,
                refresh_token: issued.refresh_token,
            });
        }
        match serde_json::from_slice::<OAuthError>(&body) {
            Ok(e) => Err(Failure::Refused {
                code: e.error,
                message: e.error_description,
            }),
            Err(_) => Err(self.odd(status, &body)),
        }
    }

    /// `login --github-token`: the GitHub token of standard input exchanged
    /// (RFC 8693) for a Sandcastle token, which alone is stored.
    pub(super) async fn login_exchange(&self, cx: &mut Context) -> Res<()> {
        let tokens = Tokens::of(cx)?;
        let mut github = String::new();
        cx.stdin
            .read_to_string(&mut github)
            .map_err(|e| said(format!("reading standard input: {e}")))?;
        let github = github.trim();
        if github.is_empty() {
            return Err(said(
                "no GitHub token on standard input: e.g. gh auth token | sandcastle login --github-token",
            ));
        }
        let form = [
            ("grant_type", TOKEN_EXCHANGE),
            ("subject_token", github),
            ("subject_token_type", ACCESS_TOKEN),
        ];
        let stored = self.token(&form, cx.clock.now().as_secs()).await?;
        tokens.save(&stored)
    }

    /// `login`: the browser flow of the CLI's built-in client, its redirect
    /// taken on a loopback listener of a port the system chooses.
    pub(super) async fn login_browser(&self, cx: &mut Context) -> Res<()> {
        let tokens = Tokens::of(cx)?;
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|e| said(format!("listening on a loopback port: {e}")))?;
        let port = listener
            .local_addr()
            .map_err(|e| said(format!("listening on a loopback port: {e}")))?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}{CLI_CALLBACK_PATH}");
        let (verifier, state) = (pkce::random(), pkce::random());
        let mut url = self.endpoint(&["authorize"]);
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", CLI_CLIENT_ID),
            ("redirect_uri", &redirect_uri),
            ("state", &state),
            ("code_challenge", &pkce::s256(&verifier)),
            ("code_challenge_method", "S256"),
        ]);
        writeln!(
            cx.stdout,
            "Open this URL in a browser to log in to {}:\n{url}",
            self.base
        )
        .and_then(|()| cx.stdout.flush())
        .map_err(|e| output(&e))?;
        let params = redirected(listener, state).await?;
        if let Some(failure) = failure_of(&params) {
            return Err(failure);
        }
        let code = &params["code"];
        let form = [
            ("grant_type", AUTHORIZATION_CODE),
            ("code", code),
            ("client_id", CLI_CLIENT_ID),
            ("redirect_uri", &redirect_uri),
            ("code_verifier", &verifier),
        ];
        let stored = self.token(&form, cx.clock.now().as_secs()).await?;
        tokens.save(&stored)
    }
}

/// Why a redirect to the callback ends the login: the error it carries,
/// or that it carries no code. `None` when it carries a code.
fn failure_of(params: &HashMap<String, String>) -> Option<Failure> {
    if let Some(error) = params.get("error") {
        let message = params.get("error_description").cloned();
        return Some(Failure::Refused {
            code: error.clone(),
            message: message.unwrap_or_default(),
        });
    }
    (!params.contains_key("code")).then(|| said("the redirect carried neither a code nor an error"))
}

/// The query of the first redirect to the callback on `listener` that
/// carries this login's `state`; any other request is answered and ignored.
/// The redirect's page says what the command prints when it ends the login,
/// and is sent before the query is returned: the command may exit at once.
async fn redirected(
    listener: tokio::net::TcpListener,
    state: String,
) -> Res<HashMap<String, String>> {
    use axum::{extract::Query, http::StatusCode, response::IntoResponse};
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let callback = move |Query(params): Query<HashMap<String, String>>| {
        let (tx, ours) = (tx.clone(), params.get("state") == Some(&state));
        async move {
            if !ours {
                return (StatusCode::BAD_REQUEST, "not the redirect of this login\n")
                    .into_response();
            }
            let page = match failure_of(&params) {
                None => {
                    "Sandcastle: the login goes on in the terminal; this window can be closed.\n"
                        .to_owned()
                }
                Some(failure) => format!("Sandcastle: the login failed: {failure}\n"),
            };
            let _ = tx.try_send(params);
            page.into_response()
        }
    };
    let app = axum::Router::new().route(CLI_CALLBACK_PATH, axum::routing::get(callback));
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = stopped.await;
            })
            .into_future(),
    );
    let params = rx.recv().await;
    // a graceful end: the connection that brought the redirect sends its page first
    let _ = stop.send(());
    let _ = server.await;
    params.ok_or_else(|| said("the loopback listener stopped"))
}
