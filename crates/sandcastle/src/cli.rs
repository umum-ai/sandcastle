//! The command-line client (PRD §6.4): `validate` offline (its own module),
//! and `login`, `create`, `destroy`,
//! `status`, `wait`, `logs`, `list`, `approve`, `unlock`, `config` and
//! `approve-config`
//! against an instance, each command the
//! REST route of the same operation (`docs/rest.md`) with
//! its answer printed as YAML in the server's order of fields, and a refusal
//! as `<code>: <message>` on standard error.
//!
//! The instance is `--url`, else `SANDCASTLE_URL`: `https`, or plain `http`
//! to a loopback address only, checked before anything is sent; a path
//! prefix is kept, and every endpoint (REST and OAuth) is under it. No
//! redirect is followed, and no proxy is used: a credential goes to the
//! instance only. Every REST request carries the CLI's mark
//! (`Sandcastle-Surface: cli`).
//!
//! Tokens are kept per instance URL in a directory of the user's
//! ([`TOKEN_DIR`], else `$XDG_CONFIG_HOME/sandcastle/tokens`, else
//! `$HOME/.config/sandcastle/tokens`), one owner-only file per instance:
//! the access token, its expiry on the CLI's clock, and the refresh token of
//! a browser login. `SANDCASTLE_TOKEN` overrides them.

use std::{
    collections::{BTreeMap, HashMap},
    io::{Read, Write},
    net::Ipv4Addr,
    path::PathBuf,
    sync::Arc,
};

use clap::{Args, Parser, Subcommand};
use reqwest::{Method, StatusCode, header::CONTENT_TYPE};
use sandcastle_core::{
    clock::{Clock, SystemClock},
    config::parse_duration,
    pkce,
};
use sandcastle_server::{
    CLI_CALLBACK_PATH, CLI_CLIENT_ID, SURFACE_HEADER,
    auth::{ACCESS_TOKEN, AUTHORIZATION_CODE, REFRESH_TOKEN, TOKEN_EXCHANGE},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

/// The variable that points the CLI at another token directory.
pub const TOKEN_DIR: &str = "SANDCASTLE_TOKEN_DIR";
/// A stored access token this close to its expiry, in seconds, is renewed
/// before it is used, when a refresh token is stored with it.
const MARGIN: u64 = 60;

/// What a run of the CLI is given: its environment, standard streams and
/// the clock it judges a token's expiry by.
pub struct Context {
    pub vars: BTreeMap<String, String>,
    pub stdin: Box<dyn Read + Send + Sync>,
    pub stdout: Box<dyn Write + Send + Sync>,
    pub stderr: Box<dyn Write + Send + Sync>,
    pub clock: Arc<dyn Clock>,
}

impl Context {
    /// The process's own: its environment (the UTF-8 part), streams and the
    /// system clock.
    pub fn process() -> Self {
        let vars = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect();
        Self {
            vars,
            stdin: Box::new(std::io::stdin()),
            stdout: Box::new(std::io::stdout()),
            stderr: Box::new(std::io::stderr()),
            clock: Arc::new(SystemClock),
        }
    }

    fn var(&self, name: &str) -> Option<&str> {
        self.vars
            .get(name)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }
}

#[derive(Args, Debug)]
pub struct Instance {
    /// The instance's URL (else SANDCASTLE_URL): https, or http to
    /// 127.0.0.1 or [::1]; it may carry a path prefix.
    #[arg(long)]
    url: Option<String>,
}

/// The commands of the client.
#[derive(Subcommand, Debug)]
pub enum Command {
    /// Get a Sandcastle token for the instance and keep it for that
    /// instance: by the browser flow (prints the URL to open; a loopback
    /// listener takes the redirect), or with --github-token by exchanging a
    /// GitHub token read from standard input.
    Login {
        #[command(flatten)]
        instance: Instance,
        /// Read a GitHub token from standard input (e.g. `gh auth token |
        /// sandcastle login --github-token`) and exchange it; it is never
        /// stored.
        #[arg(long)]
        github_token: bool,
    },
    /// Create or update a staging: its handle.
    Create {
        #[command(flatten)]
        instance: Instance,
        name: String,
        /// Refs of services, as <service>=<ref>: a branch, a commit SHA or
        /// #<PR> (a pull request, at its head).
        overrides: Vec<String>,
        /// The command's request id (sent as Idempotency-Key): the same
        /// command sent again answers the first answer.
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Destroy a staging: its handle.
    Destroy {
        #[command(flatten)]
        instance: Instance,
        name: String,
        #[arg(long)]
        request_id: Option<String>,
    },
    /// The result block of a staging's latest seq.
    Status {
        #[command(flatten)]
        instance: Instance,
        name: String,
    },
    /// Wait for a seq (the latest by default) to end: its result block once
    /// terminal (`needs_attention` and `awaiting_approval` among them), at
    /// the timeout, or superseded at once. Exits 0 only on ready or
    /// destroyed.
    Wait {
        #[command(flatten)]
        instance: Instance,
        name: String,
        #[arg(long)]
        seq: Option<u64>,
        /// At most 15m, e.g. 90s or 10m.
        #[arg(long, default_value = "15m")]
        timeout: String,
    },
    /// The events of a seq (the latest by default), with the links to full
    /// output.
    Logs {
        #[command(flatten)]
        instance: Instance,
        name: String,
        #[arg(long)]
        seq: Option<u64>,
    },
    /// The live stagings.
    List {
        #[command(flatten)]
        instance: Instance,
    },
    /// Approve the content a staging waits on (approvers only): its id, as
    /// the result block's `approval.id` shows it.
    Approve {
        #[command(flatten)]
        instance: Instance,
        id: String,
    },
    /// Release the lock on a staging's IaC state that its seq waits on
    /// (approvers only), by its id as the result block's `attention.lock.id`
    /// shows it: the same seq goes on.
    Unlock {
        #[command(flatten)]
        instance: Instance,
        name: String,
        lock: String,
    },
    /// The instance's configs: the current one (its id and the control
    /// repository's commit it came from; null while nothing is approved)
    /// and the pending one (its id, commit, the link to its content and its
    /// problems; null when there is none).
    Config {
        #[command(flatten)]
        instance: Instance,
    },
    /// Approve the pending config (approvers only), by its id as `config`
    /// shows it: it becomes the current config.
    ApproveConfig {
        #[command(flatten)]
        instance: Instance,
        id: String,
    },
    /// Check a config and the code it points to offline, as its approval and
    /// a create's step `trust` would: no instance, token or network. Prints
    /// what it checked, or every problem and exits 1.
    Validate {
        /// The config file, the control repository's (PRD §12).
        #[arg(long)]
        config: PathBuf,
        /// A local checkout of a repository: of the stack's, and of each
        /// service's that has a module. Repeated.
        #[arg(long, value_name = "OWNER/REPO=DIR")]
        checkout: Vec<String>,
    },
}

#[derive(Parser)]
#[command(name = "sandcastle")]
struct Client {
    #[command(subcommand)]
    command: Command,
}

/// Parses `args` (without the program's name) as a command of the client
/// and runs it: its exit code.
pub async fn run<I, T>(args: I, mut cx: Context) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let args = std::iter::once("sandcastle".into()).chain(args.into_iter().map(Into::into));
    match Client::try_parse_from(args) {
        Ok(client) => execute(client.command, cx).await,
        Err(e) => {
            let _ = write!(cx.stderr, "{}", e.render());
            e.exit_code()
        }
    }
}

/// Runs `command`: its exit code (0, or 1 on any failure; `wait` also 1 on
/// an ending other than ready or destroyed).
pub async fn execute(command: Command, mut cx: Context) -> i32 {
    let code = match command.run(&mut cx).await {
        Ok(code) => code,
        Err(failure) => {
            let _ = writeln!(cx.stderr, "{failure}");
            1
        }
    };
    let _ = cx.stdout.flush();
    let _ = cx.stderr.flush();
    code
}

/// Why a command failed: a refusal of the instance (its REST or OAuth
/// error code and message), or something said plainly.
#[derive(Debug)]
enum Failure {
    Refused { code: String, message: String },
    Said(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused { code, message } => write!(f, "{code}: {message}"),
            Self::Said(text) => f.write_str(text),
        }
    }
}

type Res<T> = Result<T, Failure>;

fn said(text: impl Into<String>) -> Failure {
    Failure::Said(text.into())
}

fn output(e: std::io::Error) -> Failure {
    said(format!("writing standard output: {e}"))
}

/// An error with its sources, as one line.
fn chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        text = format!("{text}: {s}");
        source = s.source();
    }
    text
}

impl Command {
    async fn run(self, cx: &mut Context) -> Res<i32> {
        use Method as M;
        let mut code = 0;
        let answer = match self {
            Self::Login {
                instance,
                github_token,
            } => {
                let at = At::new(&instance, cx)?;
                match github_token {
                    true => at.login_exchange(cx).await?,
                    false => at.login_browser(cx).await?,
                }
                writeln!(cx.stdout, "logged in to {}", at.base).map_err(output)?;
                return Ok(0);
            }
            Self::Create {
                instance,
                name,
                overrides,
                request_id,
            } => {
                let at = At::new(&instance, cx)?;
                let overrides = overrides
                    .iter()
                    .map(|o| match o.split_once('=') {
                        Some((svc, r)) if !svc.is_empty() && !r.is_empty() => Ok((svc, r)),
                        _ => Err(said(format!("an override is <service>=<ref>, not {o:?}"))),
                    })
                    .collect::<Res<BTreeMap<_, _>>>()?;
                let body = serde_json::json!({"name": name, "overrides": overrides});
                let call = Call::new(M::POST, &["stagings"]).key(request_id);
                at.rest(cx, call.body(body)).await?
            }
            Self::Destroy {
                instance,
                name,
                request_id,
            } => {
                let at = At::new(&instance, cx)?;
                let call = Call::new(M::DELETE, &["stagings", &name]).key(request_id);
                at.rest(cx, call).await?
            }
            Self::Status { instance, name } => {
                let at = At::new(&instance, cx)?;
                at.rest(cx, Call::new(M::GET, &["stagings", &name])).await?
            }
            Self::Wait {
                instance,
                name,
                seq,
                timeout,
            } => {
                let at = At::new(&instance, cx)?;
                let timeout = parse_duration(&timeout).map_err(|e| {
                    said(format!(
                        "--timeout {timeout:?} is not a duration such as 90s, 10m or 15m: {e:#}"
                    ))
                })?;
                let seq = at.seq(cx, &name, seq).await?;
                let call = Call::new(M::GET, &["stagings", &name, "wait"]).query(&[
                    ("seq", seq.to_string()),
                    ("timeout_seconds", timeout.as_secs().to_string()),
                ]);
                let block = at.rest(cx, call).await?;
                let status = block.get("status").and_then(serde_yaml::Value::as_str);
                if !matches!(status, Some("ready" | "destroyed")) {
                    code = 1;
                }
                block
            }
            Self::Logs {
                instance,
                name,
                seq,
            } => {
                let at = At::new(&instance, cx)?;
                let seq = at.seq(cx, &name, seq).await?;
                let call = Call::new(M::GET, &["stagings", &name, "logs"])
                    .query(&[("seq", seq.to_string())]);
                at.rest(cx, call).await?
            }
            Self::List { instance } => {
                let at = At::new(&instance, cx)?;
                at.rest(cx, Call::new(M::GET, &["stagings"])).await?
            }
            Self::Approve { instance, id } => {
                let at = At::new(&instance, cx)?;
                at.rest(cx, Call::new(M::POST, &["approvals", &id])).await?
            }
            Self::Unlock {
                instance,
                name,
                lock,
            } => {
                let at = At::new(&instance, cx)?;
                let path = ["stagings", name.as_str(), "unlock", lock.as_str()];
                at.rest(cx, Call::new(M::POST, &path)).await?
            }
            Self::Config { instance } => {
                let at = At::new(&instance, cx)?;
                at.rest(cx, Call::new(M::GET, &["config"])).await?
            }
            Self::ApproveConfig { instance, id } => {
                let at = At::new(&instance, cx)?;
                at.rest(cx, Call::new(M::POST, &["config", &id])).await?
            }
            Self::Validate { config, checkout } => {
                let (out, err) = (&mut *cx.stdout, &mut *cx.stderr);
                let run = crate::validate::validate(&config, &checkout, out, err);
                return run.await.map_err(output);
            }
        };
        let text =
            serde_yaml::to_string(&answer).map_err(|e| said(format!("the answer as YAML: {e}")))?;
        cx.stdout.write_all(text.as_bytes()).map_err(output)?;
        Ok(code)
    }
}

/// The instance URL `given` as the CLI calls and keys it: `https`, or
/// `http` to a loopback address (`127.0.0.0/8`, `[::1]`); no query,
/// fragment or user; without a trailing slash.
pub fn instance_url(given: &str) -> Result<String, String> {
    let url =
        Url::parse(given).map_err(|e| format!("the instance URL {given} is not a URL: {e}"))?;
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
                "refusing the instance URL {given}: plain http carries tokens only to a loopback address (127.0.0.1, [::1]); use https"
            ));
        }
        _ => return Err(format!("the instance URL {given} is not http(s)")),
    }
    if url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(format!(
            "the instance URL {given} has a query, a fragment or a user: it has none of them"
        ));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// A REST call: method, path segments under `/v1`, query, request id, body.
struct Call {
    method: Method,
    segments: Vec<String>,
    query: Vec<(&'static str, String)>,
    key: Option<String>,
    body: Option<serde_json::Value>,
}

impl Call {
    fn new(method: Method, segments: &[&str]) -> Self {
        Self {
            method,
            segments: segments.iter().map(|s| s.to_string()).collect(),
            query: Vec::new(),
            key: None,
            body: None,
        }
    }

    fn query(mut self, query: &[(&'static str, String)]) -> Self {
        self.query = query.to_vec();
        self
    }

    fn key(mut self, key: Option<String>) -> Self {
        self.key = key;
        self
    }

    fn body(mut self, body: serde_json::Value) -> Self {
        self.body = Some(body);
        self
    }
}

/// The instance a command talks to.
struct At {
    /// Its URL, checked ([`instance_url`]): the key of its stored token.
    base: String,
    http: reqwest::Client,
}

impl At {
    fn new(instance: &Instance, cx: &Context) -> Res<Self> {
        let given = instance
            .url
            .as_deref()
            .or_else(|| cx.var("SANDCASTLE_URL"))
            .ok_or_else(|| said("no instance: give --url <instance URL> or set SANDCASTLE_URL"))?;
        let base = instance_url(given).map_err(said)?;
        // every request the CLI sends carries its mark (attribution only)
        let mark = reqwest::header::HeaderMap::from_iter([(
            reqwest::header::HeaderName::from_static(SURFACE_HEADER),
            reqwest::header::HeaderValue::from_static("cli"),
        )]);
        let http = reqwest::Client::builder()
            .default_headers(mark)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|e| said(format!("the HTTP client cannot be built: {}", chain(&e))))?;
        Ok(Self { base, http })
    }

    /// The endpoint at `segments` under the instance URL.
    fn endpoint(&self, segments: &[&str]) -> Url {
        let mut url = Url::parse(&self.base).expect("a checked instance URL");
        url.path_segments_mut()
            .expect("an http(s) URL has a path")
            .pop_if_empty()
            .extend(segments);
        url
    }

    /// Sends `request`: the status and the body of an answer that is not a
    /// redirect (which is not followed).
    async fn send(&self, request: reqwest::RequestBuilder) -> Res<(StatusCode, Vec<u8>)> {
        let unreachable = |e: reqwest::Error| match e.is_builder() {
            true => said(format!("the request cannot be made: {}", chain(&e))),
            false => said(format!(
                "cannot reach the instance at {}: {}",
                self.base,
                chain(&e)
            )),
        };
        let response = request.send().await.map_err(unreachable)?;
        let status = response.status();
        if status.is_redirection() {
            let to = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("nowhere");
            return Err(said(format!(
                "the instance at {} answered {status}, redirecting to {to}: not followed (a credential goes to the instance only)",
                self.base
            )));
        }
        let body = response.bytes().await.map_err(unreachable)?;
        Ok((status, body.to_vec()))
    }

    /// An answer that is neither a success nor an error of the expected shape.
    fn odd(&self, status: StatusCode, body: &[u8]) -> Failure {
        let text = String::from_utf8_lossy(body);
        let text: String = text.trim().chars().take(300).collect();
        said(format!(
            "the instance at {} answered {status}: {text}",
            self.base
        ))
    }

    /// The REST call `call` with the bearer: the answer's JSON (in its
    /// order), or the refusal `{code, message}`.
    async fn rest(&self, cx: &Context, call: Call) -> Res<serde_yaml::Value> {
        // a dot segment would change the route (the URL drops it): refused
        // as REST refuses a name's segment that starts with `.`
        if let Some(dot) = call.segments.iter().find(|s| *s == "." || *s == "..") {
            return Err(Failure::Refused {
                code: "invalid_path".into(),
                message: format!("{dot:?} is not a segment of [A-Za-z0-9._-]"),
            });
        }
        let token = self.bearer(cx).await?;
        let mut segments = vec!["v1"];
        segments.extend(call.segments.iter().map(String::as_str));
        let mut url = self.endpoint(&segments);
        if !call.query.is_empty() {
            url.query_pairs_mut().extend_pairs(&call.query);
        }
        let mut request = self.http.request(call.method, url).bearer_auth(token);
        if let Some(key) = call.key {
            request = request.header("idempotency-key", key);
        }
        if let Some(body) = call.body {
            request = request
                .header(CONTENT_TYPE, "application/json")
                .body(body.to_string());
        }
        let (status, body) = self.send(request).await?;
        if status.is_success() {
            return serde_json::from_slice(&body).map_err(|_| self.odd(status, &body));
        }
        #[derive(Deserialize)]
        struct Refusal {
            code: String,
            message: String,
        }
        match serde_json::from_slice::<Refusal>(&body) {
            Ok(Refusal { code, message }) => Err(Failure::Refused { code, message }),
            Err(_) => Err(self.odd(status, &body)),
        }
    }

    /// The given seq, else the seq of the staging's latest result block.
    async fn seq(&self, cx: &Context, name: &str, seq: Option<u64>) -> Res<u64> {
        if let Some(seq) = seq {
            return Ok(seq);
        }
        let block = self
            .rest(cx, Call::new(Method::GET, &["stagings", name]))
            .await?;
        block
            .get("seq")
            .and_then(serde_yaml::Value::as_u64)
            .ok_or_else(|| said("the instance's result block has no seq"))
    }

    /// `SANDCASTLE_TOKEN`, else the stored access token, renewed first with
    /// the stored refresh token when it has expired (the rotated pair kept).
    async fn bearer(&self, cx: &Context) -> Res<String> {
        if let Some(token) = cx.var("SANDCASTLE_TOKEN") {
            return Ok(token.to_owned());
        }
        let tokens = Tokens::of(cx)?;
        let login = format!("run `sandcastle login --url {}`", self.base);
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
        #[derive(Deserialize)]
        struct Issued {
            access_token: String,
            expires_in: u64,
            refresh_token: Option<String>,
        }
        #[derive(Deserialize)]
        struct OAuthError {
            error: String,
            #[serde(default)]
            error_description: String,
        }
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
    async fn login_exchange(&self, cx: &mut Context) -> Res<()> {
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
    async fn login_browser(&self, cx: &mut Context) -> Res<()> {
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
        .map_err(output)?;
        let params = redirected(listener, state).await?;
        if let Some(error) = params.get("error") {
            let message = params.get("error_description").cloned();
            return Err(Failure::Refused {
                code: error.clone(),
                message: message.unwrap_or_default(),
            });
        }
        let code = params
            .get("code")
            .ok_or_else(|| said("the redirect carried neither a code nor an error"))?;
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

/// The query of the first redirect to the callback on `listener` that
/// carries this login's `state`; any other request is answered and ignored.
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
            let done = params.contains_key("code");
            let _ = tx.try_send(params);
            match done {
                true => {
                    "Sandcastle: the login goes on in the terminal; this window can be closed.\n"
                }
                false => "Sandcastle: the login failed; the terminal says why.\n",
            }
            .into_response()
        }
    };
    let app = axum::Router::new().route(CLI_CALLBACK_PATH, axum::routing::get(callback));
    let server = tokio::spawn(axum::serve(listener, app).into_future());
    let params = rx.recv().await;
    // the connection that brought it is a task of its own: its answer is sent
    server.abort();
    params.ok_or_else(|| said("the loopback listener stopped"))
}

/// The tokens of one instance as its file keeps them.
#[derive(Serialize, Deserialize)]
struct Stored {
    url: String,
    access_token: String,
    /// Seconds since the epoch on the CLI's clock.
    expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
}

/// The token directory: one owner-only file per instance URL, named by the
/// SHA-256 of the URL.
struct Tokens {
    dir: PathBuf,
}

impl Tokens {
    fn of(cx: &Context) -> Res<Self> {
        let dir = if let Some(dir) = cx.var(TOKEN_DIR) {
            PathBuf::from(dir)
        } else if let Some(xdg) = cx.var("XDG_CONFIG_HOME") {
            PathBuf::from(xdg).join("sandcastle/tokens")
        } else if let Some(home) = cx.var("HOME") {
            PathBuf::from(home).join(".config/sandcastle/tokens")
        } else {
            return Err(said(format!(
                "no directory for tokens: set {TOKEN_DIR}, XDG_CONFIG_HOME or HOME"
            )));
        };
        Ok(Self { dir })
    }

    fn file(&self, url: &str) -> PathBuf {
        let hash: String = Sha256::digest(url.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        self.dir.join(format!("{hash}.json"))
    }

    fn load(&self, url: &str) -> Res<Option<Stored>> {
        let file = self.file(url);
        let bytes = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(said(format!("reading {}: {e}", file.display()))),
        };
        let stored: Stored = serde_json::from_slice(&bytes)
            .map_err(|e| said(format!("{} is not a token file: {e}", file.display())))?;
        Ok((stored.url == url).then_some(stored))
    }

    /// Replaces the instance's file at once: written owner-only beside it,
    /// then renamed over it.
    fn save(&self, stored: &Stored) -> Res<()> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let failed =
            |e: std::io::Error| said(format!("storing the token in {}: {e}", self.dir.display()));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .map_err(failed)?;
        let temp = self.dir.join(format!(".{}.tmp", pkce::random()));
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .and_then(|mut f| {
                f.write_all(&serde_json::to_vec(stored).expect("JSON of strings and a number"))?;
                f.sync_all()
            })
            .and_then(|()| std::fs::rename(&temp, self.file(&stored.url)));
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        written.map_err(failed)
    }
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
