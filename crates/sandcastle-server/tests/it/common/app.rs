//! The GitHub App on the fake GitHub, in the test's process: the fake's
//! router (`router_with_stand`) on the test's clock, served on a loopback
//! listener, with the demo repositories and the harness's config in the
//! control repository; the product's client authenticating as the App with a
//! key made once; and a `serve` over the harness's Store and doubles whose
//! GitHub, and bot, is that client.

use std::{path::Path, sync::Arc};

use axum::{
    Router,
    body::Body,
    extract::Request,
    http::StatusCode,
    middleware::{Next, from_fn},
};
use http_body_util::BodyExt;
use sandcastle_core::{
    closure,
    config::{Config, Settings},
    ops::{Converge, Ops, Providers},
    staging::{Component, ResultBlock},
    trust,
};
use sandcastle_github::{Bot, HttpGitHub};
use sandcastle_local::fake_github::{
    BOT_LOGIN, Installation, Repos, Stand, USERS, router_with_stand,
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::mpsc::UnboundedReceiver};
use tower::ServiceExt;

use super::{CONFIG, Harness, INSTANCE_MARK, KEY, WEBHOOK_SECRET, closures::record_trust};

/// The App's id on the fake GitHub.
pub const APP_ID: &str = "4242";
/// The App's key pair (private, public), made once for every test.
pub static APP_KEY: std::sync::LazyLock<(String, String)> =
    std::sync::LazyLock::new(|| sandcastle_local::secrets::app_key_pair().unwrap());

/// The App's installation on the fake, delivering to `webhook_url`, its
/// tokens living GitHub's hour.
pub fn installation(webhook_url: String) -> Installation {
    Installation {
        webhook_url,
        webhook_secret: WEBHOOK_SECRET.into(),
        app_id: APP_ID.into(),
        public_key: APP_KEY.1.clone(),
        token_lifetime: sandcastle_local::fake_github::TOKEN_LIFETIME,
    }
}

/// GitHub at `base` as the App, on the test's clock.
pub fn as_app(base: &str, clock: Arc<sandcastle_core::clock::ManualClock>) -> HttpGitHub {
    let github = HttpGitHub::new(base).with_app_key(APP_ID, &APP_KEY.0, clock);
    github.unwrap()
}

/// The demo repositories, and those of `extra` (`owner/repo/branch/files`).
pub fn demo_repos(extra: Option<&Path>) -> Repos {
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
    let demo = Repos::load(&demo).unwrap();
    match extra {
        Some(dir) => demo.with(Repos::load(dir).unwrap()).unwrap(),
        None => demo,
    }
}

/// Ops of `h` with the instance settings `settings` whose GitHub, and bot,
/// is `github`.
pub fn ops_on(h: &Harness, settings: Arc<Settings>, github: &Arc<HttpGitHub>) -> Ops {
    let ops = Ops::new(
        Providers {
            settings,
            store: h.store.clone(),
            github: github.clone(),
            executor: h.executor.clone(),
            images: h.images.clone(),
            builder: h.build_with.clone(),
            registry: h.registry.clone(),
            state: h.iac.clone(),
            clock: h.clock.clone(),
        },
        h.executor.process(),
    );
    ops.with_faults(h.faults.clone())
        .with_comments(Arc::new(Bot {
            github: github.clone(),
            login: BOT_LOGIN.into(),
        }))
}

/// The greeting of the last head of PR #11 of `demo/hello` on the fake.
pub const DELETED_HEAD_GREETING: &str = "hello from merged pull request 11, its branch deleted\n";

/// What [`OnFake::serve_with`] changes: the config's text, the directory
/// of repositories served in place of the demo's (the control repository
/// is written there; nothing is trusted then), and the way to the fake `serve` takes (a layer of the
/// test's around its router).
#[derive(Default)]
pub struct Extra {
    pub config: Option<Box<dyn FnOnce(String) -> String + Send>>,
    pub repos: Option<tempfile::TempDir>,
    pub gateway: Option<Box<dyn FnOnce(Router) -> Router + Send>>,
    /// A directory of repositories served beside the others.
    pub also: Option<std::path::PathBuf>,
    /// The fake in the Google Cloud stand's mode.
    pub stand: Option<Stand>,
}

/// The fake GitHub served with the App installed, delivering to a `serve`
/// of the harness on the App's client, demo-approver its approver; the
/// stack of `demo/infra`'s `main` on the fake is trusted, as if approved
/// once.
pub struct OnFake {
    /// The fake's router, for the test's own reads and writes.
    pub fake: Router,
    pub github: Arc<HttpGitHub>,
    /// The fake's base URL, as `serve` reaches it.
    pub base: String,
    pub ops: Arc<Ops>,
    /// `serve`'s router (also served on its listener).
    pub router: Router,
    /// The status of each webhook delivery, as it is answered.
    pub answers: UnboundedReceiver<StatusCode>,
}

impl OnFake {
    /// `serve` of `h` with the instance settings `settings`, served on
    /// `listener`, on the harness's config with `web`'s module `deploy` (the
    /// fake's stack calls it), pushed to the fake's control repository and
    /// current; the stack and `web`'s module at their `main` trusted.
    pub async fn serve(h: &Harness, settings: Arc<Settings>, listener: TcpListener) -> Self {
        Self::serve_with(h, settings, listener, Extra::default()).await
    }

    /// [`OnFake::serve`], the config, the repositories and the way to the
    /// fake as `extra` changes them.
    pub async fn serve_with(
        h: &Harness,
        settings: Arc<Settings>,
        listener: TcpListener,
        extra: Extra,
    ) -> Self {
        let text = CONFIG.replace(INSTANCE_MARK, &h.instance).replace(
            "web: {repo: demo/web, build: {dockerfile: Dockerfile}}",
            "web: {repo: demo/web, build: {dockerfile: Dockerfile}, module: deploy}",
        );
        let text = extra.config.into_iter().fold(text, |text, edit| edit(text));
        let own = extra.repos.is_some();
        let control = extra.repos.unwrap_or_else(|| tempfile::tempdir().unwrap());
        let file = control.path().join(&settings.control.repo).join("main");
        std::fs::create_dir_all(&file).unwrap();
        std::fs::write(file.join(&settings.control.path), &text).unwrap();
        let repos = if own {
            Repos::load(control.path()).unwrap()
        } else {
            demo_repos(Some(control.path()))
        };
        let repos = match &extra.also {
            Some(dir) => repos.with(Repos::load(dir).unwrap()).unwrap(),
            None => repos,
        };
        let current = sandcastle_core::control::Current {
            id: sandcastle_core::config::config_id(text.as_bytes()),
            commit: repos.resolve(&settings.control.repo, "main").unwrap(),
            content: text.clone(),
        };
        sandcastle_core::control::make_current(&*h.store, &current).unwrap();
        let config = Config::from_yaml(&text).unwrap();
        if !own {
            trust(h, &settings, &config, &repos, None).await;
            if config.services.contains_key("web") {
                trust(h, &settings, &config, &repos, Some("web")).await;
            }
        }

        let webhook_url = format!("http://{}/github/webhook", listener.local_addr().unwrap());
        let fake = router_with_stand(
            repos,
            None,
            Some(installation(webhook_url)),
            h.clock.clone(),
            extra.stand,
        );
        let github = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", github.local_addr().unwrap());
        let gateway = extra
            .gateway
            .map_or_else(|| fake.clone(), |gateway| gateway(fake.clone()));
        tokio::spawn(axum::serve(github, gateway).into_future());
        let github = Arc::new(as_app(&base, h.clock.clone()));
        let ops = ops_on(h, settings, &github).with_approvers(vec![USERS[2].0.into()]);
        let ops = Arc::new(ops);

        let (answered, answers) = tokio::sync::mpsc::unbounded_channel();
        let router = sandcastle_server::router(ops.clone(), KEY, None, Some(WEBHOOK_SECRET)).layer(
            from_fn(move |request: Request, next: Next| {
                let delivery = request.uri().path() == "/github/webhook";
                let answered = answered.clone();
                async move {
                    let response = next.run(request).await;
                    if delivery {
                        let _ = answered.send(response.status());
                    }
                    response
                }
            }),
        );
        tokio::spawn(axum::serve(listener, router.clone()).into_future());
        Self {
            fake,
            github,
            base,
            ops,
            router,
            answers,
        }
    }

    /// Runs the execution of the latest start of `name` to its end on the
    /// App's client; then its process is gone.
    pub async fn run(&self, h: &Harness, name: &str, seq: u64) -> ResultBlock {
        let id = h.executor.last(name);
        let converge = Converge {
            github: self.github.clone(),
            ..h.converge_as(&id)
        };
        let result = converge.run(name, seq).await;
        h.executor.kill(&id);
        result.unwrap()
    }

    /// PR #11 of `demo/hello` as the fake shows it, merged and its head
    /// branch `pr-deleted` gone: its last head's SHA, a commit the fake
    /// still serves by that SHA.
    pub async fn deleted_head(&self) -> String {
        let (status, pull) = self.read("/repos/demo/hello/pulls/11").await;
        assert_eq!(status, StatusCode::OK, "{pull}");
        assert_eq!(
            (&pull["state"], &pull["merged"]),
            (&json!("closed"), &json!(true))
        );
        assert_eq!(pull["head"]["ref"], "pr-deleted");
        let gone = self.read("/repos/demo/hello/branches/pr-deleted").await;
        assert_eq!(gone.0, StatusCode::NOT_FOUND, "{}", gone.1);
        let sha = pull["head"]["sha"].as_str().unwrap().to_owned();
        let commit = self.read(&format!("/repos/demo/hello/commits/{sha}")).await;
        assert_eq!(commit.0, StatusCode::OK, "{}", commit.1);
        sha
    }

    /// `GET path` of the fake, anonymous: its status and JSON (`null` when
    /// none).
    pub async fn read(&self, path: &str) -> (StatusCode, Value) {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let answer = self.fake.clone().oneshot(request).await.unwrap();
        let status = answer.status();
        let body = answer.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }
}

/// Writes the trust record of the config's stack (or of the module of the
/// service `svc`) at the head of its repository's `main` in `repos`, as an
/// approval of it would.
async fn trust(
    h: &Harness,
    settings: &Settings,
    config: &Config,
    repos: &Repos,
    svc: Option<&str>,
) {
    let repo = svc.map_or(&config.stack.repo, |svc| &config.services[svc].repo);
    let sha = repos.resolve(repo, "main").unwrap();
    let dir = tempfile::tempdir().unwrap();
    for (path, bytes) in repos.tree(repo, &sha).unwrap() {
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    }
    let remotes = closure::Remotes {
        repos: &config.repos,
        checkout: None,
    };
    let reader = closure::Reader::of(config.iac.as_ref());
    let (role, path, closure) = if let Some(svc) = svc {
        let module = config.services[svc].module.as_deref().unwrap();
        let read = closure::service(dir.path(), module, &remotes, reader);
        let closure = read.await.unwrap();
        (trust::SERVICE, closure.entry.clone(), closure)
    } else {
        let (path, modules) = (&config.stack.path, config.modules());
        let read = closure::stack(dir.path(), path, &modules, &remotes, reader);
        (trust::STACK, path.clone(), read.await.unwrap())
    };
    let component = Component::at(
        &settings.github,
        repo,
        &sha,
        "main",
        &path,
        &closure.directories,
    );
    let digest = trust::digest(role, &closure);
    record_trust(&*h.store, role, &digest, component);
}
