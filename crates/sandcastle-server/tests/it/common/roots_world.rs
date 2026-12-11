//! A PR's long-lived roots on the fake GitHub served in this process, as
//! the App ([`OnFake`]), on repositories of the test's own: `demo/hello`
//! (installation 1; the fake's issues and comments live there) with the
//! roots `network`, `app` (following `network`) and `dns`,
//! `demo-second/hello` (installation 2) with the root `edge`, and
//! `demo/infra`, `demo/web` and `demo/site` (installation 1, the config's
//! other repositories) with none; PRs opened
//! there deliver to `serve`, comments on them are commands, a pass of
//! `sandcastle reconcile` makes their merge commits. Every request `serve`
//! makes of the fake is seen, with the token it carried.

use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Body,
    extract::Request,
    http::StatusCode,
    middleware::{Next, from_fn},
    response::IntoResponse,
};
use http_body_util::BodyExt;
use sandcastle_core::{
    basis::Basis,
    config::Settings,
    replies::marker,
    roots::{RootPr, reply_id},
};
use sandcastle_local::fake_github::{BOT_LOGIN, USERS};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{
    Extra, Harness, OnFake, SETTINGS,
    meets::{Instead, Meets, elsewhere},
};

/// The repository of the roots the PRs change.
pub const PLATFORM: &str = "demo/hello";

/// The config's `expiry_interval`, which `serve`'s background loop waits
/// out between passes: no call's timeout is as long.
pub const INTERVAL: std::time::Duration = std::time::Duration::from_mins(7);

/// The roots: three in [`PLATFORM`], one on the second installation.
const ROOTS: &str = "roots:
  - {name: app, repo: demo/hello, path: roots/app, depends_on: [network]}
  - {name: dns, repo: demo/hello, path: roots/dns}
  - {name: network, repo: demo/hello, path: roots/network}
  - {name: edge, repo: demo-second/hello, path: roots/edge}
";

/// The files of [`PLATFORM`]'s `main`.
const MAIN: [(&str, &str); 3] = [
    ("roots/app/main.tf", "# app\n"),
    ("roots/dns/main.tf", "# dns\n"),
    ("roots/network/main.tf", "# network\n"),
];

/// A request `serve` made of the fake: its method, path and the token of
/// its `Authorization` (empty without one).
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub token: String,
}

/// A branch of [`PLATFORM`] for a PR: its name, the branch it derives from
/// (`main`, or another of these listed before it) and the files it changes.
pub struct Branch<'a> {
    pub name: &'a str,
    pub base: &'a str,
    pub files: &'a [(&'a str, &'a str)],
}

/// What the gateway does with the request armed.
enum Held {
    UntilReleased,
    Answered(StatusCode),
}

/// A request of `serve` the gateway holds once: the first whose method and
/// path are those armed, told when reached and let go when released; or
/// answers at once with a status of its own, keeping the request.
#[derive(Default)]
pub struct Gate {
    armed: Mutex<Option<(String, String, Held)>>,
    kept: Mutex<Option<Request>>,
    /// What the requests of a path meet instead of the fake's answer.
    pub meets: Meets,
    pub reached: tokio::sync::Notify,
    pub release: tokio::sync::Notify,
}

impl Gate {
    /// Holds the next request `method path`.
    pub fn arm(&self, method: &str, path: &str) {
        *self.armed.lock().unwrap() = Some((method.into(), path.into(), Held::UntilReleased));
    }

    /// Answers the next request `method path` with `status`: it has not
    /// reached the fake ([`RootsWorld::land`] makes it).
    pub fn answer(&self, method: &str, path: &str, status: StatusCode) {
        *self.armed.lock().unwrap() = Some((method.into(), path.into(), Held::Answered(status)));
    }

    /// What to do with `method path`, when it is the request armed,
    /// disarming it.
    fn take(&self, method: &str, path: &str) -> Option<Held> {
        let hit = (self.armed.lock().unwrap()).take_if(|(m, p, _)| m == method && p == path);
        hit.map(|(_, _, held)| held)
    }

    /// Keeps `request`, sent again as a new one.
    async fn keep(&self, request: Request) {
        let (mut parts, body) = request.into_parts();
        // the route's matched path, which a new routing would see twice
        parts.extensions.clear();
        let body = body.collect().await.unwrap().to_bytes();
        *self.kept.lock().unwrap() = Some(Request::from_parts(parts, body.into()));
    }
}

pub struct RootsWorld {
    pub h: Harness,
    /// The instance's public URL, the audience of its access tokens.
    pub url: String,
    pub f: OnFake,
    /// Every request `serve` (and reconcile) made of the fake, in order.
    pub seen: Arc<Mutex<Vec<Seen>>>,
    pub gate: Arc<Gate>,
}

/// Writes `files` (path, text) of `branch` of `repo` under `dir`.
fn layout(dir: &Path, repo: &str, branch: &str, files: &[(&str, &str)]) {
    for (path, text) in files {
        let file = dir.join(repo).join(branch).join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
}

/// The settings of the harness's instance, reached at `url`.
pub fn settings(h: &Harness, url: &str) -> Arc<Settings> {
    let text = SETTINGS
        .replace("http://sandcastle.test:8080/", url)
        .replace("{instance}", &h.instance);
    Arc::new(Settings::from_yaml(&text).unwrap())
}

impl RootsWorld {
    /// The world with `branches` of [`PLATFORM`], on an instance of the
    /// local adapter.
    pub async fn new(branches: &[Branch<'_>]) -> Self {
        Self::new_with(branches, "").await
    }

    /// [`RootsWorld::new`], `roots` (entries of the config's `roots`, one
    /// per line, or keys of the config after them) listed after the world's
    /// own.
    pub async fn new_with(branches: &[Branch<'_>], roots: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for repo in ["demo/infra", "demo/web", "demo/site"] {
            layout(dir.path(), repo, "main", &[("README.md", "no root\n")]);
        }
        let roots = roots.to_owned();
        let edit = Box::new(move |text: String| format!("{text}{roots}"));
        Self::over(Harness::new(), dir, branches, edit).await
    }

    /// The world on the harness `h`: the config's other repositories, and
    /// what `main` of [`PLATFORM`] holds beside the roots, as `dir` has
    /// them, the config as `edit` changes it.
    pub async fn over(
        h: Harness,
        dir: tempfile::TempDir,
        branches: &[Branch<'_>],
        edit: Box<dyn FnOnce(String) -> String + Send>,
    ) -> Self {
        layout(dir.path(), PLATFORM, "main", &MAIN);
        let edge = [("roots/edge/main.tf", "# edge\n")];
        layout(dir.path(), "demo-second/hello", "main", &edge);
        for branch in branches {
            let base = format!("{}\n", branch.base);
            layout(dir.path(), PLATFORM, branch.name, &[(".base", &base)]);
            layout(dir.path(), PLATFORM, branch.name, branch.files);
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let seen = Arc::<Mutex<Vec<Seen>>>::default();
        let gate = Arc::<Gate>::default();
        let extra = Extra {
            config: Some(Box::new(move |text: String| {
                let interval = format!("expiry_interval: {}m", INTERVAL.as_secs() / 60);
                let text = text
                    .replace("expiry_interval: 30s", &interval)
                    .replace("allow: [demo-agent,", "allow: [demo-agent, demo-approver,")
                    .replace(
                        "repos: [demo/infra,",
                        "repos: [demo-second/hello, demo/infra,",
                    );
                edit(format!("{text}{ROOTS}"))
            })),
            repos: Some(dir),
            gateway: Some(Box::new({
                let (seen, gate) = (seen.clone(), gate.clone());
                move |fake: Router| {
                    fake.layer(from_fn(move |r: Request, next: Next| {
                        let gate = gate.clone();
                        let there = elsewhere(r.uri());
                        let token = r.headers().get("authorization");
                        let token = token.and_then(|t| t.to_str().ok()).unwrap_or_default();
                        let token = token.rsplit(' ').next().unwrap_or_default().to_owned();
                        seen.lock().unwrap().push(Seen {
                            method: r.method().to_string(),
                            path: r.uri().path().to_owned(),
                            token,
                        });
                        async move {
                            let met = there.or_else(|| gate.meets.met(r.uri().path()));
                            if let Some(met) = met {
                                return met;
                            }
                            match gate.take(r.method().as_str(), r.uri().path()) {
                                Some(Held::Answered(status)) => {
                                    gate.keep(r).await;
                                    return status.into_response();
                                }
                                Some(Held::UntilReleased) => {
                                    gate.reached.notify_one();
                                    gate.release.notified().await;
                                }
                                None => {}
                            }
                            next.run(r).await
                        }
                    }))
                }
            })),
            ..Extra::default()
        };
        let f = OnFake::serve_with(&h, settings(&h, &url), listener, extra).await;
        Self {
            h,
            url,
            f,
            seen,
            gate,
        }
    }

    /// An access token of the instance for the demo account `user`.
    pub fn token(&self, user: usize) -> String {
        let url = self.url.trim_end_matches('/');
        let claims = json!({"iss": url, "aud": url, "sub": USERS[user].0, "iat": 0, "exp": 4_000_000_000_u64, "jti": "test"});
        let key = jsonwebtoken::EncodingKey::from_secret(super::KEY).unwrap();
        jsonwebtoken::encode(&jsonwebtoken::Header::default(), &claims, &key).unwrap()
    }

    /// `POST /v1/approvals/{id}` as the demo account `user`: its status and
    /// JSON.
    pub async fn rest_approve(&self, user: usize, id: &str) -> (u16, Value) {
        let request = Request::post(format!("/v1/approvals/{id}"))
            .header("authorization", format!("Bearer {}", self.token(user)))
            .body(Body::empty())
            .unwrap();
        let (status, body) = super::send(self.f.router.clone(), request).await;
        (status, serde_json::from_str(&body).unwrap_or(Value::Null))
    }

    /// Answers each request of `path` 502 from now on; none: no more.
    pub fn down(&self, path: Option<&str>) {
        match path {
            Some(path) => (self.gate.meets).set(path, usize::MAX, Instead::Status(502)),
            None => self.gate.meets.clear(),
        }
    }

    /// The request the gate answered itself ([`Gate::answer`]) reaches the
    /// fake now.
    pub async fn land(&self) {
        let late = self.gate.kept.lock().unwrap().take().expect("one kept");
        let (status, answer) = self.fake(late).await;
        assert!(status.is_success(), "{status}: {answer}");
    }

    /// `request` to the fake: its status and JSON (`null` when none).
    pub async fn fake(&self, request: Request<Body>) -> (StatusCode, Value) {
        let answer = self.f.fake.clone().oneshot(request).await.unwrap();
        let status = answer.status();
        let body = answer.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    /// `POST path` of the fake with the JSON `body`, as the demo account
    /// `user` (an index of [`USERS`]).
    pub async fn post(&self, user: usize, path: &str, body: &Value) -> (StatusCode, Value) {
        self.post_with(USERS[user].1, path, body).await
    }

    /// [`Self::post`] with the GitHub token `token`.
    pub async fn post_with(&self, token: &str, path: &str, body: &Value) -> (StatusCode, Value) {
        let request = Request::post(path)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        self.fake(request).await
    }

    /// The status of the next delivery `serve` answered other than 204 (a
    /// delivery it ignores: the bot's own comments): that of the event the
    /// test caused.
    pub async fn handled(&mut self) -> StatusCode {
        loop {
            let status = self.f.answers.recv().await.unwrap();
            if status != StatusCode::NO_CONTENT {
                return status;
            }
        }
    }

    /// Opens a PR of [`PLATFORM`] from `branch` onto `main` as demo-agent,
    /// once `serve` handled its delivery: its number.
    pub async fn open(&mut self, branch: &str) -> u64 {
        let body = json!({"title": branch, "head": branch, "base": "main"});
        let path = format!("/repos/{PLATFORM}/pulls");
        let (status, pull) = self.post(0, &path, &body).await;
        assert_eq!(status, StatusCode::CREATED, "{pull}");
        assert_eq!(self.handled().await, StatusCode::ACCEPTED);
        pull["number"].as_u64().unwrap()
    }

    /// `body` commented on `repo#n` as `user`, once `serve` handled it:
    /// the bot's reply to it.
    pub async fn comment(&mut self, user: usize, repo: &str, n: u64, body: &str) -> String {
        let path = format!("/repos/{repo}/issues/{n}/comments");
        let (status, posted) = self.post(user, &path, &json!({"body": body})).await;
        assert_eq!(status, StatusCode::CREATED, "{posted}");
        assert_eq!(self.handled().await, StatusCode::ACCEPTED);
        let roots = marker(&reply_id(&basis(repo, n)));
        let answers = self.comments(repo, n).await;
        let answer = answers.iter().rev().find(|c| {
            c["user"]["login"] == BOT_LOGIN && !c["body"].as_str().unwrap().ends_with(&roots)
        });
        answer.expect("the command's reply")["body"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// The comments on `repo#n`.
    pub async fn comments(&self, repo: &str, n: u64) -> Vec<Value> {
        let path = format!("/repos/{repo}/issues/{n}/comments");
        let (status, listed) = self.f.read(&path).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        listed.as_array().unwrap().clone()
    }

    /// The roots reply on PR `n` of [`PLATFORM`]: one comment of the bot.
    pub async fn reply(&self, n: u64) -> String {
        let roots = marker(&reply_id(&basis(PLATFORM, n)));
        let all = self.comments(PLATFORM, n).await;
        let replies: Vec<&str> = (all.iter())
            .filter_map(|c| c["body"].as_str())
            .filter(|b| b.ends_with(&roots))
            .collect();
        let [one] = replies.as_slice() else {
            panic!("{all:#?}")
        };
        (*one).to_owned()
    }

    /// PR `n`'s record.
    pub fn record(&self, n: u64) -> RootPr {
        let read = sandcastle_core::roots::read(&*self.h.store, &basis(PLATFORM, n));
        read.unwrap().expect("the PR's record").1
    }

    /// PR `n`'s current root approval id.
    pub fn id(&self, n: u64) -> String {
        self.record(n).approval.expect("an approval id")
    }

    /// A pass of `sandcastle reconcile`: its lines.
    pub async fn pass(&self) -> Vec<String> {
        sandcastle_server::reconcile(&self.f.ops).await
    }

    /// The commits created on the fake (`/_stand/git-commits`).
    pub async fn created(&self) -> Vec<Value> {
        let (status, created) = self.f.read("/_stand/git-commits").await;
        assert_eq!(status, StatusCode::OK, "{created}");
        created["created"].as_array().unwrap().clone()
    }

    /// PR `n` as the fake shows it.
    pub async fn pull(&self, n: u64) -> Value {
        let (status, pull) = self.f.read(&format!("/repos/{PLATFORM}/pulls/{n}")).await;
        assert_eq!(status, StatusCode::OK, "{pull}");
        pull
    }

    /// The SHA `main` of [`PLATFORM`] points at.
    pub async fn main(&self) -> String {
        self.tip("main").await
    }

    /// The SHA `branch` of [`PLATFORM`] points at.
    pub async fn tip(&self, branch: &str) -> String {
        let path = format!("/repos/{PLATFORM}/branches/{branch}");
        let (status, branch) = self.f.read(&path).await;
        assert_eq!(status, StatusCode::OK, "{branch}");
        branch["commit"]["sha"].as_str().unwrap().to_owned()
    }

    /// Holds PR `n`'s test merge as `hold` (`pending`, `frozen`, `none`).
    pub async fn hold(&self, n: u64, hold: &str) {
        let path = format!("/_stand/repos/{PLATFORM}/pulls/{n}/test-merge");
        let request = Request::post(path)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(format!("hold={hold}")))
            .unwrap();
        let (status, answer) = self.fake(request).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }

    /// Pushes a commit to PR `n`'s head branch and delivers it
    /// (`synchronize`), once `serve` handled it: its new head.
    pub async fn push_delivered(&mut self, n: u64) -> String {
        let path = format!("/_stand/repos/{PLATFORM}/pulls/{n}/push");
        let (status, pushed) = self.post(0, &path, &json!({})).await;
        assert_eq!(status, StatusCode::OK, "{pushed}");
        assert_eq!(self.handled().await, StatusCode::ACCEPTED);
        pushed["sha"].as_str().unwrap().to_owned()
    }

    /// Fast-forwards `branch` of [`PLATFORM`] to the commit of `to`, which
    /// derives from it, delivering nothing: its new SHA.
    pub async fn forward(&self, branch: &str, to: &str) -> String {
        let path = format!("/_stand/repos/{PLATFORM}/branches/{branch}/push");
        let (status, moved) = self.post(0, &path, &json!({ "to": to })).await;
        assert_eq!(status, StatusCode::OK, "{moved}");
        moved["sha"].as_str().unwrap().to_owned()
    }

    /// The parents of the commit `sha` of [`PLATFORM`], as the Git database
    /// reads them.
    pub async fn parents(&self, sha: &str) -> Vec<String> {
        let path = format!("/repos/{PLATFORM}/git/commits/{sha}");
        let (status, commit) = self.f.read(&path).await;
        assert_eq!(status, StatusCode::OK, "{commit}");
        let parents = commit["parents"].as_array().unwrap().iter();
        parents
            .map(|p| p["sha"].as_str().unwrap().to_owned())
            .collect()
    }

    /// Pushes `files` to `branch` of [`PLATFORM`], delivering nothing: its
    /// new SHA.
    pub async fn push(&self, branch: &str, files: &[(&str, &str)]) -> String {
        let files: serde_json::Map<String, Value> = (files.iter())
            .map(|(path, text)| ((*path).to_owned(), (*text).into()))
            .collect();
        let path = format!("/_stand/repos/{PLATFORM}/branches/{branch}/push");
        let (status, pushed) = self.post(0, &path, &json!({ "files": files })).await;
        assert_eq!(status, StatusCode::OK, "{pushed}");
        pushed["sha"].as_str().unwrap().to_owned()
    }
}

/// `repo#n` as a basis.
pub fn basis(repo: &str, n: u64) -> Basis {
    Basis {
        repo: repo.into(),
        number: n,
    }
}
