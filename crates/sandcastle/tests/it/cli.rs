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
use serde_json::{Value, json};

const ALLOWED: &str = "gho_demo_agent_secret";
const OUTSIDER: &str = "gho_outsider_secret";
/// The GitHub token of the harness's approver, `second-agent`.
const APPROVER: &str = "gho_second_agent_secret";
/// A signing key of a second instance.
const OTHER_KEY: &[u8] = b"a second instance's signing key!";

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
}

impl Stand {
    async fn new() -> Self {
        Self::with(Harness::new()).await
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

#[tokio::test]
async fn login_by_github_token_keeps_one_owner_only_token_per_instance_url_under_its_prefix() {
    let h = Harness::new();
    let (listener, origin) = listen().await;
    let (a, b) = (format!("{origin}/a"), format!("{origin}/b"));
    let both = Router::new()
        .nest("/a", instance(&h, &a, KEY))
        .nest("/b", instance(&h, &b, OTHER_KEY));
    serve(listener, both);
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("tokens");
    let vars = || BTreeMap::from([(TOKEN_DIR.to_string(), dir.display().to_string())]);
    for url in [&a, &b] {
        let out = cli(
            &h,
            vars(),
            &format!("{ALLOWED}\n"),
            &["login", "--github-token", "--url", url],
        )
        .await;
        assert_eq!(
            (out.code, out.stdout.as_str()),
            (0, format!("logged in to {url}\n").as_str()),
            "{out:?}"
        );
        assert_eq!(out.stderr, "");
    }
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let files = stored(&dir);
    assert_eq!(files.len(), 2, "{files:?}");
    let mut tokens = BTreeMap::new();
    for file in &files {
        assert_eq!(
            std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let text = std::fs::read_to_string(file).unwrap();
        assert!(!text.contains(ALLOWED), "{text}");
        let stored: Value = serde_json::from_str(&text).unwrap();
        assert!(stored.get("refresh_token").is_none(), "{stored}");
        tokens.insert(stored["url"].as_str().unwrap().to_owned(), stored);
    }
    assert_eq!(tokens.keys().collect::<Vec<_>>(), [&a, &b]);
    // each prefix is its own instance: one's token is refused at the other
    let refused = http()
        .get(format!("{b}/v1/stagings"))
        .bearer_auth(tokens[&a]["access_token"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 401);
    for url in [&a, &b] {
        let out = cli(&h, vars(), "", &["list", "--url", url]).await;
        assert_eq!(out.yaml(), json!({"stagings": []}));
    }
    assert!(
        h.said().iter().all(|l| !l.contains(ALLOWED)),
        "{:?}",
        h.said()
    );
}

#[tokio::test]
async fn login_by_github_token_outside_allow_ends_with_the_oauth_error_and_stores_nothing() {
    let s = Stand::new().await;
    let out = s
        .cli_with(&[], OUTSIDER, &["login", "--github-token"])
        .await;
    assert_eq!(out.code, 1, "{out:?}");
    assert_eq!(
        out.stderr,
        "invalid_request: the subject_token names no account allowed on this instance\n"
    );
    assert_eq!(out.stdout, "");
    let out = s.cli_with(&[], " \n", &["login", "--github-token"]).await;
    out.says("no GitHub token on standard input");
    assert_eq!(s.stored(), [] as [std::path::PathBuf; 0]);
    for line in s.h.said() {
        assert!(!line.contains(OUTSIDER), "{line}");
    }
}

/// The CLI marks each request it sends, its token exchange as its REST calls.
#[tokio::test]
async fn every_request_of_the_cli_carries_its_mark() {
    let h = Harness::new();
    let (listener, url) = listen().await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let router = instance(&h, &url, KEY).layer(axum::middleware::from_fn(
        move |request: axum::extract::Request, next: axum::middleware::Next| {
            let mark = request.headers().get("sandcastle-surface").cloned();
            let path = request.uri().path().to_owned();
            record.lock().unwrap().push((path, mark));
            next.run(request)
        },
    ));
    serve(listener, router);
    let tokens = tempfile::tempdir().unwrap();
    let vars = BTreeMap::from([
        ("SANDCASTLE_URL".to_string(), url),
        (TOKEN_DIR.to_string(), tokens.path().display().to_string()),
    ]);
    let login = cli(&h, vars.clone(), ALLOWED, &["login", "--github-token"]).await;
    assert_eq!(login.code, 0, "{login:?}");
    assert_eq!(cli(&h, vars, "", &["list"]).await.code, 0);
    let mark = Some(axum::http::HeaderValue::from_static("cli"));
    assert_eq!(
        *seen.lock().unwrap(),
        [
            ("/oauth/token".to_owned(), mark.clone()),
            ("/v1/stagings".to_owned(), mark)
        ]
    );
}

/// How the person answers the browser login.
enum How {
    Approve(&'static str),
    Decline,
    GitHubFails,
}

/// A browser `login`: the person follows the printed URL through the
/// consent page (which names the CLI) and GitHub, and the browser is sent
/// to the CLI's loopback listener. The run, and every code and token the
/// person's side saw.
async fn browser_login(s: &Stand, how: How) -> (Out, Vec<String>) {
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
    let page = b.get(&path(&url)).await;
    assert_eq!(page.status, 200, "{page:?}");
    assert!(
        page.body.contains("<strong>Sandcastle CLI</strong>"),
        "{}",
        page.body
    );
    let to_cli = match how {
        How::Decline => b.decide(&page, "decline").await.location.unwrap(),
        How::Approve(_) | How::GitHubFails => {
            let github = b.decide(&page, "approve").await.location.unwrap();
            let login = if let How::Approve(login) = how {
                login
            } else {
                "demo-agent"
            };
            let back = s.h.github.approve(&github, login);
            if matches!(how, How::GitHubFails) {
                *s.h.github.down.lock().unwrap() = Some("connection refused".into());
            }
            b.get(&path(&back)).await.location.unwrap()
        }
    };
    assert!(to_cli.starts_with(&format!("{redirect}?")), "{to_cli}");
    let shown = http().get(&to_cli).send().await.unwrap();
    assert_eq!(shown.status(), 200);
    let code = login.await.unwrap();
    let mut secrets: Vec<String> = s.h.github.issued.lock().unwrap().clone();
    secrets.extend(query_of(&to_cli).get("code").cloned());
    let out = Out {
        code,
        stdout: out.text(),
        stderr: err.text(),
    };
    (out, secrets)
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

#[tokio::test]
async fn the_browser_login_stores_the_access_and_refresh_tokens_and_the_commands_work() {
    let s = Stand::new().await;
    let (out, mut secrets) = browser_login(&s, How::Approve("demo-agent")).await;
    assert_eq!(out.code, 0, "{out:?}");
    assert!(
        out.stdout.ends_with(&format!("logged in to {}\n", s.url)),
        "{out:?}"
    );
    let file = s.file();
    assert_eq!(file["url"], s.url.as_str());
    assert_eq!(file["expires_at"], s.h.now().as_secs() + 3600);
    secrets.push(file["refresh_token"].as_str().unwrap().to_owned());
    no_leak(&s, &out, &secrets);
    assert_eq!(s.cli(&["list"]).await.yaml(), json!({"stagings": []}));
}

#[tokio::test]
async fn a_browser_login_refused_ends_with_the_oauth_error_and_stores_nothing() {
    for (how, said) in [
        (
            How::Approve("outsider"),
            "access_denied: the GitHub account is not allowed on this instance\n",
        ),
        (
            How::Decline,
            "access_denied: the authorization was declined\n",
        ),
        (
            How::GitHubFails,
            "temporarily_unavailable: GitHub did not tell the account\n",
        ),
    ] {
        let s = Stand::new().await;
        let (out, secrets) = browser_login(&s, how).await;
        assert_eq!((out.code, out.stderr.as_str()), (1, said), "{out:?}");
        assert_eq!(s.stored(), [] as [std::path::PathBuf; 0]);
        if !secrets.is_empty() {
            no_leak(&s, &out, &secrets);
        }
    }
}

#[tokio::test]
async fn an_expired_access_token_is_renewed_with_the_rotated_refresh_token() {
    let s = Stand::new().await;
    let (out, _) = browser_login(&s, How::Approve("demo-agent")).await;
    assert_eq!(out.code, 0, "{out:?}");
    let mut refresh = s.file()["refresh_token"].clone();
    for _ in 0..2 {
        s.h.advance(3600);
        assert_eq!(s.cli(&["list"]).await.yaml(), json!({"stagings": []}));
        let file = s.file();
        assert_ne!(file["refresh_token"], refresh);
        assert_eq!(file["expires_at"], s.h.now().as_secs() + 3600);
        refresh = file["refresh_token"].clone();
    }
    // a refresh token the instance refuses
    s.h.advance(3600);
    let mut file = s.file();
    file["refresh_token"] = json!("not-a-refresh-token");
    s.write_file(&file);
    let out = s.cli(&["list"]).await;
    out.says("could not be renewed (invalid_grant: ");
    out.says(&format!("run `sandcastle login --url {}` again", s.url));
    // none at all, as after a login by token exchange
    file.as_object_mut().unwrap().remove("refresh_token");
    s.write_file(&file);
    let out = s.cli(&["list"]).await;
    out.says(&format!(
        "the stored token for {} has expired: run `sandcastle login --url {}` again",
        s.url, s.url
    ));
}

/// A token of the exchange has no refresh token: it is used up to the last
/// second the instance accepts it, then the CLI says to log in.
#[tokio::test]
async fn a_token_of_the_exchange_works_until_its_expiry() {
    let s = Stand::new().await;
    s.login().await;
    s.h.advance(3599);
    assert_eq!(s.cli(&["list"]).await.yaml(), json!({"stagings": []}));
    s.h.advance(1);
    s.cli(&["list"]).await.says(&format!(
        "the stored token for {} has expired: run `sandcastle login --url {}` again",
        s.url, s.url
    ));
}

#[tokio::test]
async fn the_commands_print_what_rest_answers_as_yaml() {
    let s = Stand::new().await;
    s.login().await;
    let create = s
        .cli(&[
            "create",
            "demo",
            "web=feature",
            "--request-id",
            "create-demo-1",
        ])
        .await;
    let handle = create.yaml();
    assert_eq!(
        (&handle["name"], &handle["seq"]),
        (&json!("demo"), &json!(1))
    );
    assert_eq!(s.h.receipt("create-demo-1")["surface"], "cli");
    let body = json!({"name": "demo", "overrides": {"web": "feature"}});
    let replayed = s
        .rest(None, "POST", "/stagings", Some("create-demo-1"), Some(body))
        .await;
    assert_eq!(replayed, (200, handle));
    s.h.run("demo", 1).await;

    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(status["status"], "ready");
    let wait = s.cli(&["wait", "demo"]).await.yaml();
    assert_eq!(
        wait,
        s.get("/stagings/demo/wait?seq=1&timeout_seconds=0").await
    );
    let logs = s.cli(&["logs", "demo"]).await.yaml();
    assert_eq!(logs, s.get("/stagings/demo/logs?seq=1").await);
    assert!(
        logs.to_string()
            .contains(&format!("{}/logs/demo/1/", s.url)),
        "{logs}"
    );
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list, s.get("/stagings").await);
    assert_eq!(list["stagings"][0]["status"], "ready");

    let destroy = s
        .cli(&["destroy", "demo", "--request-id", "destroy-demo-1"])
        .await;
    let handle = destroy.yaml();
    assert_eq!(handle["seq"], 2);
    let replayed = s
        .rest(
            None,
            "DELETE",
            "/stagings/demo",
            Some("destroy-demo-1"),
            None,
        )
        .await;
    assert_eq!(replayed, (200, handle));
    s.h.run("demo", 2).await;

    // without --seq the latest (2), with it the seq named (1)
    let destroyed = s.cli(&["wait", "demo"]).await.yaml();
    assert_eq!(destroyed["status"], "destroyed");
    assert_eq!(
        destroyed,
        s.get("/stagings/demo/wait?seq=2&timeout_seconds=0").await
    );
    // seq 1 ended before seq 2: the instance refuses to wait for it
    let ended = s.rest(
        None,
        "GET",
        "/stagings/demo/wait?seq=1&timeout_seconds=0",
        None,
        None,
    );
    s.cli(&["wait", "demo", "--seq", "1"])
        .await
        .refused(&ended.await);
    let latest = s.cli(&["logs", "demo"]).await.yaml();
    assert_eq!(latest, s.get("/stagings/demo/logs?seq=2").await);
    let earlier = s.cli(&["logs", "demo", "--seq", "1"]).await.yaml();
    assert_eq!(earlier, logs);
    assert_ne!(earlier, latest);
}

#[tokio::test]
async fn status_and_wait_show_the_basis_of_a_staging_created_by_comment_and_null_without_one() {
    let s = Stand::new().await;
    s.login().await;
    let event = common::comment_event(1, "demo/hello", 1, "sandcastle create");
    assert_eq!(common::deliver_to(s.router.clone(), &event).await, 202);
    s.h.run("hello-1", 1).await;
    let status = s.cli(&["status", "hello-1"]).await.yaml();
    assert_eq!(status["basis"], "demo/hello#1");
    assert_eq!(status, s.get("/stagings/hello-1").await);
    let wait = s.cli(&["wait", "hello-1"]).await.yaml();
    assert_eq!(wait, status);

    s.cli(&["create", "plain"]).await.yaml();
    let status = s.cli(&["status", "plain"]).await.yaml();
    assert_eq!(status["basis"], Value::Null);
}

#[tokio::test]
async fn wait_exits_non_zero_at_the_timeout_on_failed_and_on_superseded() {
    let s = Stand::new().await;
    s.login().await;
    s.cli(&["create", "demo"]).await.yaml();
    // the clock moves only while the instance's wait sleeps on it
    let out =
        s.h.driven(s.cli(&["wait", "demo", "--timeout", "30s"]))
            .await;
    assert_eq!(out.code, 1, "{out:?}");
    let block: Value = serde_yaml::from_str(&out.stdout).unwrap();
    assert_eq!(
        (&block["seq"], &block["status"]),
        (&json!(1), &json!("converging"))
    );

    s.cli(&["create", "demo", "web=feature"]).await.yaml();
    let out = s.cli(&["wait", "demo", "--seq", "1"]).await;
    assert_eq!(out.code, 1, "{out:?}");
    let block: Value = serde_yaml::from_str(&out.stdout).unwrap();
    assert_eq!(
        block,
        s.get("/stagings/demo/wait?seq=1&timeout_seconds=0").await
    );
    assert_eq!(
        (&block["status"], &block["superseded_by"]),
        (&json!("superseded"), &json!(2))
    );

    *s.h.builder.fail.lock().unwrap() = Some("ERROR: failed to solve".into());
    s.cli(&["create", "bad"]).await.yaml();
    s.h.run("bad", 1).await;
    let out = s.cli(&["wait", "bad"]).await;
    assert_eq!(out.code, 1, "{out:?}");
    let block: Value = serde_yaml::from_str(&out.stdout).unwrap();
    assert_eq!(
        block,
        s.get("/stagings/bad/wait?seq=1&timeout_seconds=0").await
    );
    assert_eq!(block["status"], "failed");
    assert!(block["error"]["message"].is_string(), "{block}");
}

#[tokio::test]
async fn a_seq_whose_three_starts_were_lost_shows_failed_as_rest_does_and_an_update_runs_it_again()
{
    // each start's launcher and execution die before either records it
    let mut h = Harness::new();
    h.stop_after_launch(h.create("demo", json!({}))).await;
    h.lose_launch("demo");
    for _ in 0..2 {
        h.stop_after_launch(sandcastle_server::reconcile(&h.ops))
            .await;
        h.lose_launch("demo");
    }
    sandcastle_server::reconcile(&h.ops).await;
    let s = Stand::with(h).await;
    s.login().await;

    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(
        (&status["seq"], &status["status"]),
        (&json!(1), &json!("failed"))
    );
    assert_eq!(status["error"]["step"], "start");
    let message = status["error"]["message"].as_str().unwrap();
    assert!(
        message.starts_with("the execution of seq 1 crashed again and again: starts 1 to 3"),
        "{message}"
    );
    let out = s.cli(&["wait", "demo"]).await;
    assert_eq!(out.code, 1, "{out:?}");
    let wait: Value = serde_yaml::from_str(&out.stdout).unwrap();
    assert_eq!(
        wait,
        s.get("/stagings/demo/wait?seq=1&timeout_seconds=0").await
    );
    assert_eq!(wait["error"], status["error"]);
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list, s.get("/stagings").await);
    let listed = &list["stagings"][0];
    assert_eq!(
        (&listed["seq"], &listed["status"]),
        (&json!(1), &json!("failed"))
    );
    let logs = s.cli(&["logs", "demo"]).await.yaml();
    assert_eq!(logs, s.get("/stagings/demo/logs?seq=1").await);
    let starts: Vec<String> = logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| match e["event"].as_str().unwrap() {
            "execution_started" => Some(format!("start {}", e["start"])),
            "lost_start" => Some(format!("lost {}", e["start"])),
            _ => None,
        })
        .collect();
    assert_eq!(
        starts,
        [
            "start 1", "lost 1", "start 2", "lost 2", "start 3", "lost 3"
        ]
    );

    let update = s.cli(&["create", "demo", "web=feature"]).await.yaml();
    assert_eq!(update["seq"], 2);
    let result = s.h.run("demo", 2).await;
    assert_eq!(
        result.status,
        sandcastle_core::staging::Status::Ready,
        "{:?}",
        result.error
    );
}

#[tokio::test]
async fn each_refusal_prints_its_rest_code_and_message_on_standard_error() {
    let s = Stand::new().await;
    s.login().await;
    let create = |body: Value| s.rest(None, "POST", "/stagings", None, Some(body));
    s.cli(&["create", "Bad"])
        .await
        .refused(&create(json!({"name": "Bad"})).await);
    let unknown = create(json!({"name": "demo", "overrides": {"nope": "main"}})).await;
    s.cli(&["create", "demo", "nope=main"])
        .await
        .refused(&unknown);

    let first = s.cli(&["create", "demo", "--request-id", "k-1"]).await;
    let again = s.cli(&["create", "demo", "--request-id", "k-1"]).await;
    assert_eq!(again.yaml(), first.yaml());
    assert_eq!(s.get("/stagings/demo").await["seq"], 1);
    let reused = s
        .rest(None, "DELETE", "/stagings/demo", Some("k-1"), None)
        .await;
    s.cli(&["destroy", "demo", "--request-id", "k-1"])
        .await
        .refused(&reused);

    for name in ["second", "third"] {
        s.cli(&["create", name]).await.yaml();
    }
    s.cli(&["create", "fourth"])
        .await
        .refused(&create(json!({"name": "fourth"})).await);
    let missing = s.rest(None, "GET", "/stagings/nosuch", None, None).await;
    s.cli(&["status", "nosuch"]).await.refused(&missing);
    let bogus = s.rest(Some("bogus"), "GET", "/stagings", None, None).await;
    s.cli_with(&[("SANDCASTLE_TOKEN", "bogus")], "", &["list"])
        .await
        .refused(&bogus);
    // a dot segment would change the route: refused as REST refuses a name
    // that starts with `.`, before anything is sent
    let dotted = s.rest(None, "GET", "/stagings/.x", None, None).await;
    s.cli(&["status", ".x"]).await.refused(&dotted);
    for dot in [".", ".."] {
        let message = dotted.1["message"].as_str().unwrap().replace(".x", dot);
        let rest = (400, json!({"code": "invalid_path", "message": message}));
        for args in [
            &["status", dot][..],
            &["destroy", dot],
            &["wait", dot, "--seq", "1"],
            &["logs", dot],
        ] {
            s.cli(args).await.refused(&rest);
        }
    }
    // demo-agent is no approver
    let approve = s
        .rest(None, "POST", "/approvals/0123456789abcdef", None, None)
        .await;
    s.cli(&["approve", "0123456789abcdef"])
        .await
        .refused(&approve);
    for (rest, code) in [
        (&approve, "not_approver"),
        (&dotted, "invalid_path"),
        (&unknown, "unknown_service"),
        (&reused, "request_id_reused"),
        (&missing, "not_found"),
        (&bogus, "unauthorized"),
    ] {
        assert_eq!(rest.1["code"], code);
    }
}

#[tokio::test]
async fn a_pr_ref_deploys_its_head_updates_to_its_moved_head_and_a_fork_or_no_pr_is_refused() {
    let s = Stand::new().await;
    s.login().await;
    let github = &s.h.github;
    let head = |branch: &str| {
        let sha = common::sha(branch);
        github.set_branch("demo/hello", branch, &sha);
        github.set_pull("demo/hello", 3, &sha, false);
        sha
    };
    github.set_pull("demo/hello", 5, &common::sha("fork-head"), true);
    // past u64 no PR's number, even where a branch has that very name
    let past_u64 = ["#99999999999999999999", "#18446744073709551616"];
    for name in past_u64 {
        github.set_branch("demo/hello", name, &common::sha(name));
    }
    let first = head("pr-3");

    assert_eq!(
        s.cli(&["create", "demo", "hello=#3"]).await.yaml()["seq"],
        1
    );
    s.h.run("demo", 1).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status["status"], "ready");
    let pinned = |sha: &str| json!({"requested": "#3", "sha": sha});
    assert_eq!(status["composition"]["hello"], pinned(&first));
    assert_eq!(s.cli(&["wait", "demo"]).await.yaml(), status);
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list["stagings"][0]["composition"], status["composition"]);
    let fetched = ("demo/hello".to_owned(), first);
    assert!(s.h.github.fetches.lock().unwrap().contains(&fetched));
    assert!(
        s.h.builder
            .greetings()
            .contains(&"hello from pr-3\n".to_owned())
    );

    // refused: nothing created, the staging's seq and composition kept,
    // nothing started; its request id again answers the same refusal
    let starts = s.h.executor.starts();
    let create = |name: &str, pr: &str| {
        let body = json!({"name": name, "overrides": {"hello": pr}});
        s.rest(None, "POST", "/stagings", None, Some(body))
    };
    // 1 is the number of an issue of demo/hello: no PR
    for (pr, code) in [
        ("#5", "fork_pr"),
        ("#99", "unresolved_ref"),
        ("#1", "unresolved_ref"),
        (past_u64[0], "unresolved_ref"),
        (past_u64[1], "unresolved_ref"),
    ] {
        for name in ["fresh", "demo"] {
            let rest = create(name, pr).await;
            assert_eq!((rest.0, rest.1["code"].as_str()), (422, Some(code)));
            let arg = format!("hello={pr}");
            let key = format!("{name}-{}", &pr[1..]);
            for _ in 0..2 {
                let args = ["create", name, &arg, "--request-id", &key];
                s.cli(&args).await.refused(&rest);
            }
        }
    }
    assert_eq!(s.h.executor.starts(), starts);
    assert!(
        s.cli(&["status", "fresh"])
            .await
            .stderr
            .starts_with("not_found: ")
    );
    assert_eq!(s.cli(&["status", "demo"]).await.yaml(), status);
    assert_eq!(s.cli(&["list"]).await.yaml(), list);
    for pr in ["#99", past_u64[0], past_u64[1]] {
        let said = create("xx", pr).await.1["message"].clone();
        assert_eq!(said, format!("{pr} is no pull request of demo/hello"));
    }
    let message = create("xx", "#5").await.1["message"].clone();
    assert!(
        message
            .as_str()
            .unwrap()
            .contains("fork PRs are not deployed"),
        "{message}"
    );

    // a push to the PR's head: the same #3 deploys it as the next seq
    let moved = head("pr-3-pushed");
    assert_eq!(
        s.cli(&["create", "demo", "hello=#3"]).await.yaml()["seq"],
        2
    );
    s.h.run("demo", 2).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(
        (&status["seq"], &status["status"]),
        (&json!(2), &json!("ready"))
    );
    assert_eq!(status["composition"]["hello"], pinned(&moved));
    let fetched = ("demo/hello".to_owned(), moved);
    assert!(s.h.github.fetches.lock().unwrap().contains(&fetched));
    assert!(
        s.h.builder
            .greetings()
            .contains(&"hello from pr-3-pushed\n".to_owned())
    );
}

#[tokio::test]
async fn sandcastle_token_overrides_the_stored_one_and_the_instance_is_the_flag_then_the_variable()
{
    let s = Stand::new().await;
    let out = s.cli(&["list"]).await;
    out.says(&format!(
        "no token for {}: run `sandcastle login --url {}`",
        s.url, s.url
    ));
    let token = s.token().await;
    let out = s
        .cli_with(&[("SANDCASTLE_TOKEN", &token)], "", &["list"])
        .await;
    assert_eq!(out.yaml(), json!({"stagings": []}));
    s.login().await;
    let bogus = s.rest(Some("bogus"), "GET", "/stagings", None, None).await;
    // a stored token is there, and the variable's is the one sent
    s.cli_with(&[("SANDCASTLE_TOKEN", "bogus")], "", &["list"])
        .await
        .refused(&bogus);

    let unreachable = [("SANDCASTLE_URL", "http://127.0.0.1:1")];
    let out = s
        .cli_with(&unreachable, "", &["list", "--url", &s.url])
        .await;
    assert_eq!(out.yaml(), json!({"stagings": []}));
    let out = s
        .cli_with(
            &[unreachable[0], ("SANDCASTLE_TOKEN", &token)],
            "",
            &["list"],
        )
        .await;
    out.says("cannot reach the instance at http://127.0.0.1:1: ");
    let out = s.cli_with(&[("SANDCASTLE_URL", "")], "", &["list"]).await;
    out.says("no instance: give --url <instance URL> or set SANDCASTLE_URL");
}

#[tokio::test]
async fn no_credential_goes_to_a_plain_http_host_off_loopback_or_through_a_redirect() {
    let s = Stand::new().await;
    let token = s.token().await;
    for args in [&["list"][..], &["login", "--github-token"]] {
        let off = [
            ("SANDCASTLE_URL", "http://sandcastle.test:8080"),
            ("SANDCASTLE_TOKEN", &token),
        ];
        let out = s.cli_with(&off, ALLOWED, args).await;
        out.says("refusing the instance URL http://sandcastle.test:8080: plain http carries tokens only to a loopback address");
    }

    // an instance that redirects everything to another host, which records what reaches it
    let reached = Arc::new(Mutex::new(Vec::new()));
    let (elsewhere, other) = listen().await;
    let record = reached.clone();
    serve(
        elsewhere,
        Router::new().fallback(move |request: axum::extract::Request| {
            record.lock().unwrap().push(request.uri().to_string());
            async { "taken" }
        }),
    );
    let (listener, redirecting) = listen().await;
    let to = format!("{other}/stolen");
    serve(
        listener,
        Router::new().fallback(move || {
            let to = to.clone();
            async move { axum::response::Redirect::temporary(&to) }
        }),
    );
    let at = [
        ("SANDCASTLE_URL", redirecting.as_str()),
        ("SANDCASTLE_TOKEN", token.as_str()),
    ];
    for args in [
        &["list"][..],
        &["status", "demo"],
        &["login", "--github-token"],
    ] {
        let out = s.cli_with(&at, ALLOWED, args).await;
        out.says(&format!(
            "answered 307 Temporary Redirect, redirecting to {other}/stolen: not followed"
        ));
        assert!(!out.stderr.contains(&token) && !out.stderr.contains(ALLOWED));
    }
    assert!(
        reached.lock().unwrap().is_empty(),
        "{:?}",
        reached.lock().unwrap()
    );
    assert_eq!(s.stored(), [] as [std::path::PathBuf; 0]);
}

/// A staging waiting for approval shows its `approval` in `status`, `wait`
/// and `list` as REST answers it; `approve` is the approver's, and a
/// refusal of demo-agent's or of a stale id is REST's `<code>: <message>`,
/// exit 1.
#[tokio::test]
async fn a_waiting_approval_shows_in_status_wait_and_list_and_approve_is_the_approvers() {
    let s = Stand::new().await;
    s.login().await;
    s.h.change_stack("infra-new");
    assert_eq!(s.cli(&["create", "demo"]).await.yaml()["seq"], 1);
    s.h.run("demo", 1).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(status["status"], "awaiting_approval");
    // its component: the stack and the module it calls, each linked
    let component = &status["approval"]["components"][0];
    let commit = common::sha("infra-new");
    let link = |dir: &str| format!("http://127.0.0.1:1/demo/infra/tree/{commit}/{dir}");
    assert_eq!(
        component["directories"],
        json!([
            {"path": "modules/web", "diff_url": link("modules/web")},
            {"path": "stack", "diff_url": link("stack")},
        ])
    );
    let id = status["approval"]["id"].as_str().unwrap().to_owned();
    let wait = s.cli(&["wait", "demo"]).await;
    assert_eq!(wait.code, 1, "{wait:?}");
    assert_eq!(serde_yaml::from_str::<Value>(&wait.stdout).unwrap(), status);
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list, s.get("/stagings").await);
    assert_eq!(list["stagings"][0]["approval"], status["approval"]);

    let path = format!("/approvals/{id}");
    let refused = s.rest(None, "POST", &path, None, None).await;
    assert_eq!(refused.0, 403, "{refused:?}");
    s.cli(&["approve", &id]).await.refused(&refused);
    assert_eq!(s.get("/stagings/demo").await, status);

    // the approver logs in with a token directory of its own
    let dir = tempfile::tempdir().unwrap();
    let as_approver = [(TOKEN_DIR, dir.path().to_str().unwrap())];
    let login = ["login", "--github-token"];
    let out = s
        .cli_with(&as_approver, &format!("{APPROVER}\n"), &login)
        .await;
    assert_eq!(out.code, 0, "{out:?}");
    let approved = s.cli_with(&as_approver, "", &["approve", &id]).await.yaml();
    assert_eq!(approved["id"], id.as_str());
    assert_eq!(approved["components"], status["approval"]["components"]);
    assert_eq!(approved["restarted"], json!([{"name": "demo", "seq": 1}]));
    s.h.run("demo", 1).await;
    assert_eq!(s.cli(&["status", "demo"]).await.yaml()["status"], "ready");
    let approver_token = s.token_of(APPROVER).await;
    let stale = s
        .rest(Some(&approver_token), "POST", &path, None, None)
        .await;
    assert_eq!(stale.0, 404, "{stale:?}");
    s.cli_with(&as_approver, "", &["approve", &id])
        .await
        .refused(&stale);
}

/// A stack calling a sibling module that calls a second one relative to
/// itself (from a `.tofu.json`): a change to that leaf only makes the next
/// create wait, and `status` names all three directories, each linked at
/// the new commit, as REST answers them.
/// `config` prints the current and pending configs as REST answers them, as
/// YAML; `approve-config` prints REST's refusal, exit 1, each with its code
/// of REST's table: `not_approver` for demo-agent; for the approver
/// `config_problems` naming each problem (the current config unchanged),
/// `stale_config` for an id once pending, `unknown_config` for any other;
/// and it approves the pending config, printed as REST answers it.
#[tokio::test]
async fn config_shows_the_configs_and_approve_config_refuses_and_approves_as_rest_does() {
    use sandcastle_core::config::config_id;
    let s = Stand::new().await;
    s.login().await;
    let text = CONFIG.replace("{instance}", "test");
    let configs = s.cli(&["config"]).await.yaml();
    assert_eq!(configs, s.get("/config").await);
    let current = json!({"id": config_id(text.as_bytes()), "commit": common::sha(&format!("control-{}", config_id(text.as_bytes())))});
    assert_eq!(configs, json!({"current": current, "pending": null}));

    // a config leaving a service's repository out of repos, pending after a pass
    let broken = text.replace("demo/web, demo/site]", "demo/site]");
    let commit = common::push_config(&s.h.github, &s.h.settings, &broken);
    assert_eq!(s.get("/config").await["pending"], Value::Null);
    sandcastle_server::reconcile(&s.h.new_ops()).await;
    let configs = s.cli(&["config"]).await.yaml();
    assert_eq!(configs, s.get("/config").await);
    let id = config_id(broken.as_bytes());
    let pending = &configs["pending"];
    assert_eq!(
        (&pending["id"], &pending["commit"]),
        (&json!(id), &json!(commit))
    );
    let problems = pending["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    let problem = problems[0].as_str().unwrap();
    assert!(
        problem.starts_with("repos does not list demo/web (the service web's)"),
        "{problem}"
    );

    let path = format!("/config/{id}");
    let refused = s.rest(None, "POST", &path, None, None).await;
    assert_eq!(refused.0, 403, "{refused:?}");
    assert_eq!(refused.1["code"], "not_approver");
    s.cli(&["approve-config", &id]).await.refused(&refused);

    let dir = tempfile::tempdir().unwrap();
    let as_approver = [(TOKEN_DIR, dir.path().to_str().unwrap())];
    let login = ["login", "--github-token"];
    let out = s
        .cli_with(&as_approver, &format!("{APPROVER}\n"), &login)
        .await;
    assert_eq!(out.code, 0, "{out:?}");
    let approver_token = s.token_of(APPROVER).await;
    let problems = s
        .rest(Some(&approver_token), "POST", &path, None, None)
        .await;
    assert_eq!(problems.0, 422, "{problems:?}");
    assert_eq!(problems.1["code"], "config_problems");
    let message = problems.1["message"].as_str().unwrap();
    assert!(message.contains(problem), "{message}");
    s.cli_with(&as_approver, "", &["approve-config", &id])
        .await
        .refused(&problems);
    assert_eq!(s.get("/config").await["current"], current);

    // a good config supersedes it: the broken one is stale, the good one approved
    let good = text.replace("stagings: 3", "stagings: 2");
    let commit = common::push_config(&s.h.github, &s.h.settings, &good);
    sandcastle_server::reconcile(&s.h.new_ops()).await;
    let stale = s
        .rest(Some(&approver_token), "POST", &path, None, None)
        .await;
    assert_eq!(stale.0, 409, "{stale:?}");
    assert_eq!(stale.1["code"], "stale_config");
    s.cli_with(&as_approver, "", &["approve-config", &id])
        .await
        .refused(&stale);
    let never = "0123456789abcdef";
    let unknown = s
        .rest(
            Some(&approver_token),
            "POST",
            &format!("/config/{never}"),
            None,
            None,
        )
        .await;
    assert_eq!(unknown.0, 404, "{unknown:?}");
    assert_eq!(unknown.1["code"], "unknown_config");
    s.cli_with(&as_approver, "", &["approve-config", never])
        .await
        .refused(&unknown);
    let id = config_id(good.as_bytes());
    let approved = s
        .cli_with(&as_approver, "", &["approve-config", &id])
        .await
        .yaml();
    assert_eq!(approved, json!({"id": id, "commit": commit}));
    let configs = s.cli(&["config"]).await.yaml();
    assert_eq!(configs, json!({"current": approved, "pending": null}));
}

#[tokio::test]
async fn a_change_to_a_leaf_module_waits_naming_every_directory_of_the_closure() {
    let s = Stand::new().await;
    s.login().await;
    let tree = |leaf: &str| {
        let file = |text: &str| (text.to_owned(), false);
        common::Tree::from([
            (
                "stack/main.tf".into(),
                file("module \"app\" {\n  source = \"../app\"\n}\n"),
            ),
            (
                "app/main.tofu.json".into(),
                file(r#"{"module": {"leaf": {"source": "./leaf"}}}"#),
            ),
            ("app/leaf/main.tf".into(), file(leaf)),
            ("docs/notes.md".into(), file("outside\n")),
        ])
    };
    let one = common::sha("infra-one");
    s.h.github
        .set_commit("demo/infra", "main", &one, tree("# one\n"));
    s.h.trust_stack(&one);
    let two = common::sha("infra-two");
    s.h.github
        .set_commit("demo/infra", "main", &two, tree("# two\n"));
    s.cli(&["create", "demo"]).await;
    s.h.run("demo", 1).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(status["status"], "awaiting_approval");
    let link = |dir: &str| format!("http://127.0.0.1:1/demo/infra/tree/{two}/{dir}");
    assert_eq!(
        status["approval"]["components"],
        json!([{
            "repo": "demo/infra",
            "path": "stack",
            "directories": [
                {"path": "app", "diff_url": link("app")},
                {"path": "app/leaf", "diff_url": link("app/leaf")},
                {"path": "stack", "diff_url": link("stack")},
            ],
        }])
    );
    // the approver's `approve` restarts the same seq, which goes on to ready
    let id = status["approval"]["id"].as_str().unwrap().to_owned();
    let dir = tempfile::tempdir().unwrap();
    let as_approver = [(TOKEN_DIR, dir.path().to_str().unwrap())];
    let login = ["login", "--github-token"];
    let out = s
        .cli_with(&as_approver, &format!("{APPROVER}\n"), &login)
        .await;
    assert_eq!(out.code, 0, "{out:?}");
    let approved = s.cli_with(&as_approver, "", &["approve", &id]).await.yaml();
    assert_eq!(approved["components"], status["approval"]["components"]);
    assert_eq!(approved["restarted"], json!([{"name": "demo", "seq": 1}]));
    s.h.run("demo", 1).await;
    let ready = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(
        (&ready["seq"], &ready["status"]),
        (&json!(1), &json!("ready"))
    );
}

/// A service with a module, called by the stack as `../svc/web`, and a
/// remote module pinned by the stack: the first create waits on both
/// components, `status` shows both (the remote module under the stack's) as
/// REST answers them, and the approver's `approve` restarts the same seq.
#[tokio::test]
async fn the_approval_names_the_stack_and_the_service_module_and_approve_restarts_the_seq() {
    let config = CONFIG
        .replace(
            "web: {repo: demo/web,",
            "web: {repo: demo/web, module: deploy,",
        )
        .replace("repos: [", "repos: [demo/modules, ");
    let h = Harness::with_config("test", std::sync::Arc::default(), &config);
    let file = |text: &str| (text.to_owned(), false);
    let banner = common::sha("modules-banner");
    let modules = common::Tree::from([("banner/main.tf".into(), file("# the banner\n"))]);
    h.github
        .set_commit("demo/modules", "main", &banner, modules);
    let web = common::sha("web-module");
    h.github.set_branch("demo/web", "main", &web);
    let mut tree = h.github.tree(&web);
    tree.insert("deploy/main.tf".into(), file("# the web module\n"));
    h.github.set_commit("demo/web", "main", &web, tree);
    let infra = common::sha("infra-calls");
    h.github.set_branch("demo/infra", "main", &infra);
    let mut tree = h.github.tree(&infra);
    let call = "module \"web_module\" {\n  source = \"../svc/web\"\n}\n";
    tree.insert("stack/svc.tf".into(), file(call));
    let remote = format!(
        "module \"banner\" {{\n  source = \"git::https://github.com/demo/modules.git//banner?ref={banner}\"\n}}\n"
    );
    tree.insert("stack/banner.tf".into(), file(&remote));
    h.github.set_commit("demo/infra", "main", &infra, tree);
    let s = Stand::with(h).await;
    s.login().await;
    s.cli(&["create", "demo"]).await;
    s.h.run("demo", 1).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(status["status"], "awaiting_approval");
    let link = |repo: &str, sha: &str, dir: &str| json!({"path": dir, "diff_url": format!("http://127.0.0.1:1/{repo}/tree/{sha}/{dir}")});
    assert_eq!(
        status["approval"]["components"],
        json!([
            {"repo": "demo/infra", "path": "stack", "directories": [
                link("demo/infra", &infra, "modules/web"), link("demo/infra", &infra, "stack")],
             "remote_modules": [{"repo": "demo/modules", "commit": banner, "path": "banner",
                "diff_url": format!("http://127.0.0.1:1/demo/modules/tree/{banner}/banner")}]},
            {"repo": "demo/web", "path": "deploy", "directories": [link("demo/web", &web, "deploy")]},
        ])
    );
    let id = status["approval"]["id"].as_str().unwrap().to_owned();
    let dir = tempfile::tempdir().unwrap();
    let as_approver = [(TOKEN_DIR, dir.path().to_str().unwrap())];
    let login = ["login", "--github-token"];
    let out = s
        .cli_with(&as_approver, &format!("{APPROVER}\n"), &login)
        .await;
    assert_eq!(out.code, 0, "{out:?}");
    let approved = s.cli_with(&as_approver, "", &["approve", &id]).await.yaml();
    assert_eq!(approved["components"], status["approval"]["components"]);
    assert_eq!(approved["restarted"], json!([{"name": "demo", "seq": 1}]));
    s.h.run("demo", 1).await;
    let ready = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(
        (&ready["seq"], &ready["status"]),
        (&json!(1), &json!("ready"))
    );
}

/// A foreign lock on a staging's state: `status`, `wait` and `list` show
/// `needs_attention` with the lock's id and holder as REST answers them,
/// `wait` exits 1; `unlock` prints REST's refusal for a non-approver, a
/// wrong id, a record replaced and a staging waiting on no lock, and the
/// approver's `unlock` with the lock's id prints what REST answers and the
/// seq converges.
#[tokio::test]
async fn a_foreign_lock_shows_in_status_wait_and_list_and_unlock_is_the_approvers() {
    let s = Stand::new().await;
    s.login().await;
    s.cli(&["create", "demo"]).await.yaml();
    s.h.run("demo", 1).await;
    let other = s.h.iac.take("demo", "operator@laptop");
    assert_eq!(
        s.cli(&["create", "demo", "web=feature"]).await.yaml()["seq"],
        2
    );
    s.h.run("demo", 2).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(status["status"], "needs_attention");
    assert_eq!(
        status["attention"],
        json!({"cause": "lock", "lock": {"id": other.id, "holder": "operator@laptop"}})
    );
    let wait = s.cli(&["wait", "demo"]).await;
    assert_eq!(wait.code, 1, "{wait:?}");
    assert_eq!(serde_yaml::from_str::<Value>(&wait.stdout).unwrap(), status);
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list, s.get("/stagings").await);
    assert_eq!(list["stagings"][0]["attention"], status["attention"]);

    let path = format!("/stagings/demo/unlock/{}", other.id);
    let refused = s.rest(None, "POST", &path, None, None).await;
    assert_eq!(refused.0, 403, "{refused:?}");
    s.cli(&["unlock", "demo", &other.id])
        .await
        .refused(&refused);

    let dir = tempfile::tempdir().unwrap();
    let as_approver = [(TOKEN_DIR, dir.path().to_str().unwrap())];
    let login = ["login", "--github-token"];
    let out = s
        .cli_with(&as_approver, &format!("{APPROVER}\n"), &login)
        .await;
    assert_eq!(out.code, 0, "{out:?}");
    let approver = s.token_of(APPROVER).await;
    let rest_as = |path: String| {
        let approver = approver.clone();
        let s = &s;
        async move { s.rest(Some(&approver), "POST", &path, None, None).await }
    };
    // a wrong id
    let wrong = rest_as("/stagings/demo/unlock/0123456789abcdef".into()).await;
    assert_eq!(
        (wrong.0, wrong.1["code"].as_str()),
        (409, Some("wrong_lock"))
    );
    s.cli_with(&as_approver, "", &["unlock", "demo", "0123456789abcdef"])
        .await
        .refused(&wrong);
    // the record replaced by one with the same id: another generation
    let kept = s.h.iac.locks.lock().unwrap()["demo"].clone();
    s.h.iac.write_lock("demo", &other.id, "operator@laptop");
    let stale = rest_as(path.clone()).await;
    assert_eq!(
        (stale.0, stale.1["code"].as_str()),
        (409, Some("stale_lock"))
    );
    s.cli_with(&as_approver, "", &["unlock", "demo", &other.id])
        .await
        .refused(&stale);
    assert_eq!(s.get("/stagings/demo").await, status);
    // the record as it was: the approver's unlock goes on
    s.h.iac.locks.lock().unwrap().insert("demo".into(), kept);
    let unlocked = s
        .cli_with(&as_approver, "", &["unlock", "demo", &other.id])
        .await
        .yaml();
    assert_eq!(
        unlocked,
        json!({"name": "demo", "seq": 2, "lock": {"id": other.id, "holder": "operator@laptop"}})
    );
    s.h.run("demo", 2).await;
    let wait = s.cli(&["wait", "demo"]).await;
    assert_eq!(wait.code, 0, "{wait:?}");
    assert_eq!(
        serde_yaml::from_str::<Value>(&wait.stdout).unwrap()["status"],
        "ready"
    );
    // a staging waiting on no lock
    let none = rest_as(path.clone()).await;
    assert_eq!(
        (none.0, none.1["code"].as_str()),
        (409, Some("not_waiting_on_lock"))
    );
    s.cli_with(&as_approver, "", &["unlock", "demo", &other.id])
        .await
        .refused(&none);
}

/// A destroy that meets a foreign lock: `status`, `wait` and `list` show
/// `needs_attention` with the lock's id and holder as REST answers them,
/// and `wait` exits 1.
#[tokio::test]
async fn a_destroy_that_meets_a_foreign_lock_shows_in_status_wait_and_list() {
    let s = Stand::new().await;
    s.login().await;
    s.cli(&["create", "demo"]).await.yaml();
    s.h.run("demo", 1).await;
    let other = s.h.iac.take("demo", "operator@laptop");
    assert_eq!(s.cli(&["destroy", "demo"]).await.yaml()["seq"], 2);
    s.h.run("demo", 2).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(
        (&status["seq"], &status["status"]),
        (&json!(2), &json!("needs_attention"))
    );
    assert_eq!(
        status["attention"],
        json!({"cause": "lock", "lock": {"id": other.id, "holder": "operator@laptop"}})
    );
    let wait = s.cli(&["wait", "demo"]).await;
    assert_eq!(wait.code, 1, "{wait:?}");
    assert_eq!(serde_yaml::from_str::<Value>(&wait.stdout).unwrap(), status);
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list, s.get("/stagings").await);
    assert_eq!(list["stagings"][0]["attention"], status["attention"]);
}

/// A container outside the staging's state: `status`, `wait` and `list`
/// show `needs_attention` with the `outside_state` block as REST answers
/// it, and `wait` exits 1.
#[tokio::test]
async fn a_container_outside_the_state_shows_in_status_wait_and_list() {
    let s = Stand::new().await;
    s.login().await;
    s.cli(&["create", "demo"]).await.yaml();
    s.h.run("demo", 1).await;
    s.h.iac.state_rm("demo", "docker_container.web");
    assert_eq!(
        s.cli(&["create", "demo", "web=feature"]).await.yaml()["seq"],
        2
    );
    s.h.run("demo", 2).await;
    let status = s.cli(&["status", "demo"]).await.yaml();
    assert_eq!(status, s.get("/stagings/demo").await);
    assert_eq!(status["status"], "needs_attention");
    let attention = &status["attention"];
    assert_eq!(attention["cause"], "outside_state");
    let id = s.h.docker.id_of("sandcastle_test_demo_web");
    assert_eq!(
        (
            &attention["resources"][0]["name"],
            &attention["resources"][0]["id"]
        ),
        (&json!("sandcastle_test_demo_web"), &json!(id))
    );
    assert!(
        attention["resources"][0]["import"]
            .as_str()
            .unwrap()
            .contains("'<address>'")
    );
    assert!(attention["message"].as_str().unwrap().contains("<address>"));
    let wait = s.cli(&["wait", "demo"]).await;
    assert_eq!(wait.code, 1, "{wait:?}");
    assert_eq!(serde_yaml::from_str::<Value>(&wait.stdout).unwrap(), status);
    let list = s.cli(&["list"]).await.yaml();
    assert_eq!(list, s.get("/stagings").await);
    assert_eq!(list["stagings"][0]["attention"], status["attention"]);
}
