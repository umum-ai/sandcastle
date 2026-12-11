//! The CLI's commands (PRD §6.4) as code, in the test's process, against the
//! real router served on a loopback listener of the test, over the real core
//! with the doubles of sandcastle-server's harness (one copy, shared by
//! path): each command answers what its REST route answers, as YAML; a
//! refusal is `<code>: <message>` on standard error; `login` by token
//! exchange and by the browser flow keeps tokens per instance URL; an
//! expired access token is renewed with the rotated refresh token; no
//! credential leaves for anything but the checked instance.

use crate::common;

use std::{
    collections::BTreeMap,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use axum::Router;
use common::{CONFIG, Harness, KEY, SETTINGS, browser::Browser, query_of};
use sandcastle::cli::{Context, TOKEN_DIR, run};
use sandcastle_core::{config::Settings, replies::GITHUB_ANSWER};
use sandcastle_github::HttpGitHub;
use sandcastle_local::fake_github::{App, Repos, router_with_app};
use serde_json::{Value, json};

mod approvals;
mod basis;
mod commands;
mod configs;
mod create_app;
mod guards;
mod length;
mod login;
mod pulls;
mod roots;
mod roots_drift;
mod roots_lock;
mod roots_status;

const ALLOWED: &str = "gho_demo_agent_secret";

/// A stream the CLI writes and the test reads, signalling each write.
#[derive(Clone)]
struct Pipe {
    text: Arc<Mutex<Vec<u8>>>,
    wrote: tokio::sync::mpsc::UnboundedSender<()>,
}

impl Pipe {
    fn new() -> (Self, tokio::sync::mpsc::UnboundedReceiver<()>) {
        let (wrote, rx) = tokio::sync::mpsc::unbounded_channel();
        let text = Arc::default();
        (Self { text, wrote }, rx)
    }

    fn text(&self) -> String {
        String::from_utf8(self.text.lock().unwrap().clone()).unwrap()
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.text.lock().unwrap().extend_from_slice(buf);
        let _ = self.wrote.send(());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// What a run of the CLI ended with.
#[derive(Debug)]
struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    /// Asserts success: standard output as JSON.
    fn yaml(&self) -> Value {
        assert_eq!(self.code, 0, "{self:?}");
        assert_eq!(self.stderr, "", "{self:?}");
        serde_yaml::from_str(&self.stdout).unwrap_or_else(|e| panic!("{e}: {self:?}"))
    }

    /// Asserts the refusal `{code, message}` REST answered, exactly, on
    /// standard error.
    fn refused(&self, rest: &(u16, Value)) {
        let (code, message) = (rest.1["code"].as_str(), rest.1["message"].as_str());
        let (code, message) = (code.unwrap(), message.unwrap());
        assert_eq!(self.code, 1, "{self:?}");
        assert_eq!(self.stdout, "", "{self:?}");
        assert_eq!(self.stderr, format!("{code}: {message}\n"));
    }

    /// Asserts a failure saying `needle` on standard error.
    fn says(&self, needle: &str) {
        assert_eq!(self.code, 1, "{self:?}");
        assert!(self.stderr.contains(needle), "{needle} in {self:?}");
    }
}

/// Binds a loopback port: the listener and its URL.
async fn listen() -> (tokio::net::TcpListener, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    (listener, url)
}

fn serve(listener: tokio::net::TcpListener, router: Router) {
    tokio::spawn(axum::serve(listener, router).into_future());
}

/// A reqwest client that follows no redirect and uses no proxy.
fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .unwrap()
}

/// An instance of the harness served at `url` (its config's `public_url`).
fn instance(h: &Harness, url: &str, key: &[u8]) -> Router {
    h.settings_with(&SETTINGS.replace("http://sandcastle.test:8080/", url), key)
}

/// The harness, its router served on a loopback listener, and a token
/// directory of the test's own.
struct Stand {
    h: Harness,
    url: String,
    router: Router,
    tokens: tempfile::TempDir,
    silent: Arc<Silent>,
}

/// The path of the fake GitHub's ([`Stand::on_fake`]) that, once set, takes
/// requests and never answers them; `held` is told of each one.
#[derive(Default)]
struct Silent {
    path: Mutex<Option<&'static str>>,
    held: tokio::sync::Notify,
}

impl Stand {
    async fn new() -> Self {
        Self::with(Harness::new()).await
    }

    /// The same, its GitHub the fake GitHub with its App, served in this
    /// process on the harness's clock.
    async fn on_fake() -> Self {
        let h = Harness::new();
        let (listener, base) = listen().await;
        let demo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
        let app = App {
            client_id: FAKE_CLIENT.into(),
            client_secret: FAKE_SECRET.into(),
        };
        let fake = router_with_app(
            Repos::load(&demo).unwrap(),
            Some(app),
            None,
            h.clock.clone(),
        );
        let silent = Arc::<Silent>::default();
        let fake = fake.layer(axum::middleware::from_fn({
            let silent = silent.clone();
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let silent = silent.clone();
                async move {
                    if *silent.path.lock().unwrap() == Some(request.uri().path()) {
                        silent.held.notify_one();
                        std::future::pending::<()>().await;
                    }
                    next.run(request).await
                }
            }
        }));
        serve(listener, fake);
        let github = HttpGitHub::new(&base).with_app(&base, FAKE_CLIENT, FAKE_SECRET);
        let (listener, url) = listen().await;
        let settings = SETTINGS.replace("http://sandcastle.test:8080/", &url);
        let settings = Settings::from_yaml(&settings.replace("{instance}", &h.instance)).unwrap();
        let router = h.router_on(&settings, KEY, Arc::new(github));
        serve(listener, router.clone());
        Self {
            h,
            url,
            router,
            tokens: tempfile::tempdir().unwrap(),
            silent,
        }
    }

    async fn with(h: Harness) -> Self {
        let (listener, url) = listen().await;
        let router = instance(&h, &url, KEY);
        serve(listener, router.clone());
        Self {
            h,
            url,
            router,
            tokens: tempfile::tempdir().unwrap(),
            silent: Arc::default(),
        }
    }

    /// The CLI's environment: the instance and the token directory.
    fn vars(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("SANDCASTLE_URL".into(), self.url.clone()),
            (TOKEN_DIR.into(), self.tokens.path().display().to_string()),
        ])
    }

    async fn cli(&self, args: &[&str]) -> Out {
        self.cli_with(&[], "", args).await
    }

    /// The CLI with `env` over [`Stand::vars`] (an empty value unsets).
    async fn cli_with(&self, env: &[(&str, &str)], stdin: &str, args: &[&str]) -> Out {
        let mut vars = self.vars();
        for (name, value) in env {
            vars.insert(name.to_string(), value.to_string());
        }
        cli(&self.h, vars, stdin, args).await
    }

    /// `login --github-token` of demo-agent.
    async fn login(&self) {
        let out = self
            .cli_with(&[], &format!("{ALLOWED}\n"), &["login", "--github-token"])
            .await;
        assert_eq!(out.code, 0, "{out:?}");
    }

    /// A Sandcastle token of demo-agent, by exchange.
    async fn token(&self) -> String {
        self.token_of(ALLOWED).await
    }

    /// A Sandcastle token of the account of the GitHub token `github`.
    async fn token_of(&self, github: &str) -> String {
        let form = [
            (
                "grant_type",
                "urn:ietf:params:oauth:grant-type:token-exchange",
            ),
            ("subject_token", github),
            (
                "subject_token_type",
                "urn:ietf:params:oauth:token-type:access_token",
            ),
        ];
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let answer = http()
            .post(format!("{}/oauth/token", self.url))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .unwrap();
        let body: Value = answer.json().await.unwrap();
        body["access_token"].as_str().unwrap().to_owned()
    }

    /// A REST call of demo-agent (or with `token`): status and JSON.
    async fn rest(
        &self,
        token: Option<&str>,
        method: &str,
        path: &str,
        key: Option<&str>,
        body: Option<Value>,
    ) -> (u16, Value) {
        let token = match token {
            Some(token) => token.to_owned(),
            None => self.token().await,
        };
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut request = http()
            .request(method, format!("{}/v1{path}", self.url))
            .bearer_auth(token);
        if let Some(key) = key {
            request = request.header("idempotency-key", key);
        }
        if let Some(body) = body {
            request = request.body(body.to_string());
        }
        let answer = request.send().await.unwrap();
        let status = answer.status().as_u16();
        (status, answer.json().await.unwrap())
    }

    async fn get(&self, path: &str) -> Value {
        let (status, body) = self.rest(None, "GET", path, None, None).await;
        assert_eq!(status, 200, "{body}");
        body
    }

    /// The files of the token directory.
    fn stored(&self) -> Vec<PathBuf> {
        stored(self.tokens.path())
    }

    /// The one stored token file's JSON.
    fn file(&self) -> Value {
        let files = self.stored();
        assert_eq!(files.len(), 1, "{files:?}");
        serde_json::from_slice(&std::fs::read(&files[0]).unwrap()).unwrap()
    }

    fn write_file(&self, value: &Value) {
        let files = self.stored();
        std::fs::write(&files[0], value.to_string()).unwrap();
    }
}

/// The files of a token directory (none when it does not exist).
fn stored(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).map_or_else(
        |_| Vec::new(),
        |entries| entries.map(|e| e.unwrap().path()).collect(),
    )
}

/// Runs the CLI with `vars`, `stdin` and the harness's clock.
async fn cli(h: &Harness, vars: BTreeMap<String, String>, stdin: &str, args: &[&str]) -> Out {
    let ((out, _), (err, _)) = (Pipe::new(), Pipe::new());
    let cx = Context {
        vars,
        stdin: Box::new(std::io::Cursor::new(stdin.as_bytes().to_vec())),
        stdout: Box::new(out.clone()),
        stderr: Box::new(err.clone()),
        clock: h.clock.clone(),
    };
    let code = run(args.to_vec(), cx).await;
    Out {
        code,
        stdout: out.text(),
        stderr: err.text(),
    }
}

/// How the person answers the browser login.
enum How {
    Approve(&'static str),
    Decline,
    /// On the fake GitHub ([`Stand::on_fake`]): the person signs in as
    /// demo-agent, then GitHub fails its API reads (the code exchange).
    GitHubFails,
    /// The same, GitHub then never answering the request to this path (the
    /// code exchange's or the user read's): its wait on the clock runs out.
    GitHubSilent(&'static str),
}

/// The fake GitHub's App, the instance's upstream in [`Stand::on_fake`].
const FAKE_CLIENT: &str = "Iv23.stand-app";
const FAKE_SECRET: &str = "the-stand-apps-client-secret-42";

/// The person at the fake GitHub's authorization page `url` signs in as
/// demo-agent; then the fake's API reads are switched off. Where GitHub
/// sends the browser back.
async fn fails_after_sign_in(url: &str) -> String {
    let back = signed_in(url).await;
    let reads = reqwest::Url::parse(url).unwrap().join("/_stand/api-reads");
    let switched = http()
        .post(reads.unwrap())
        .form(&[("refused", "true")])
        .send()
        .await;
    assert_eq!(switched.unwrap().status(), 200);
    back
}

/// The person at the fake GitHub's authorization page `url` signs in as
/// demo-agent: where GitHub sends the browser back.
async fn signed_in(url: &str) -> String {
    let page = http().get(url).send().await.unwrap();
    assert_eq!(page.status(), 200);
    let url = reqwest::Url::parse(url).unwrap();
    let mut fields: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    fields.push(("login".into(), "demo-agent".into()));
    let mut action = url.clone();
    action.set_query(None);
    let back = http().post(action).form(&fields).send().await.unwrap();
    assert_eq!(back.status(), 302);
    back.headers()["location"].to_str().unwrap().to_owned()
}

/// A browser `login`: the person follows the printed URL through the
/// consent page (which names the CLI) and GitHub, and the browser is sent
/// to the CLI's loopback listener. The run, and every code and token the
/// person's side saw, and the page the loopback listener showed.
async fn browser_login(s: &Stand, how: How) -> (Out, Vec<String>, String) {
    let ((out, mut wrote), (err, _)) = (Pipe::new(), Pipe::new());
    let cx = Context {
        vars: s.vars(),
        stdin: Box::new(std::io::empty()),
        stdout: Box::new(out.clone()),
        stderr: Box::new(err.clone()),
        clock: s.h.clock.clone(),
    };
    let login = tokio::spawn(run(["login"], cx));
    let prefix = format!("{}/authorize?", s.url);
    let url = loop {
        wrote.recv().await.unwrap();
        let text = out.text();
        if let Some(line) = text.lines().find(|l| l.starts_with(&prefix)) {
            break line.to_owned();
        }
    };
    let params = query_of(&url);
    assert_eq!(params["client_id"], "sandcastle-cli");
    let redirect = &params["redirect_uri"];
    assert!(redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/callback"));
    let path = |url: &str| url.strip_prefix(&s.url).unwrap().to_owned();
    let mut b = Browser::new(&s.router);
    let mut upstream = Vec::new();
    let page = b.get(&path(&url)).await;
    assert_eq!(page.status, 200, "{page:?}");
    assert!(
        page.body.contains("<strong>Sandcastle CLI</strong>"),
        "{}",
        page.body
    );
    let to_cli = match how {
        How::Decline => b.decide(&page, "decline").await.location.unwrap(),
        How::Approve(_) | How::GitHubFails | How::GitHubSilent(_) => {
            let github = b.decide(&page, "approve").await.location.unwrap();
            let login = if let How::Approve(login) = how {
                login
            } else {
                "demo-agent"
            };
            let back = match how {
                How::GitHubFails => fails_after_sign_in(&github).await,
                How::GitHubSilent(path) => {
                    let back = signed_in(&github).await;
                    *s.silent.path.lock().unwrap() = Some(path);
                    back
                }
                _ => s.h.github.approve(&github, login),
            };
            upstream.extend(query_of(&back).get("code").cloned());
            let back = path(&back);
            let callback = b.get(&back);
            if matches!(how, How::GitHubSilent(_)) {
                let (clock, silent) = (s.h.clock.clone(), s.silent.clone());
                let runs_out = async move {
                    silent.held.notified().await;
                    clock.until_sleeping_within(GITHUB_ANSWER).await;
                    clock.advance(GITHUB_ANSWER);
                };
                tokio::join!(callback, runs_out).0.location.unwrap()
            } else {
                callback.await.location.unwrap()
            }
        }
    };
    assert!(to_cli.starts_with(&format!("{redirect}?")), "{to_cli}");
    let shown = http().get(&to_cli).send().await.unwrap();
    assert_eq!(shown.status(), 200);
    let page = shown.text().await.unwrap();
    let code = login.await.unwrap();
    let mut secrets: Vec<String> = s.h.github.issued.lock().unwrap().clone();
    secrets.extend(query_of(&to_cli).get("code").cloned());
    secrets.extend(upstream);
    let out = Out {
        code,
        stdout: out.text(),
        stderr: err.text(),
    };
    (out, secrets, page)
}

/// Asserts that none of `secrets` is in the run's output or the server's lines.
fn no_leak(s: &Stand, out: &Out, secrets: &[String]) {
    assert_ne!(secrets, [] as [String; 0]);
    for secret in secrets {
        assert!(!out.stdout.contains(secret.as_str()), "{secret} in {out:?}");
        assert!(!out.stderr.contains(secret.as_str()), "{secret} in {out:?}");
        for line in s.h.said() {
            assert!(!line.contains(secret.as_str()), "{secret} in {line}");
        }
    }
}
