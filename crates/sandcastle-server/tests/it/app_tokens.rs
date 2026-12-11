//! The GitHub App authenticating as itself, against the fake GitHub served
//! in this process on the test's clock: the App-JWT routes (installation
//! discovery, minting, the delivery log) take only the App's key; an installation token lives
//! an hour and is renewed before its `expires_at`; one the fake refuses
//! (forgotten by a restart, or expired) is answered 401, and the product
//! mints anew and passes once retried; nothing `serve`, `converge` or
//! `reconcile` asks of the fake goes without a token; and a repository the
//! App is not installed on fails the operation that needed it.

use crate::common;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{body::Body, extract::Request, http::StatusCode};
use common::{
    APP_ID, APP_KEY, CONFIG, Harness, KEY, WEBHOOK_SECRET, as_app, demo_repos, installation, ops_on,
};
use http_body_util::BodyExt;
use sandcastle_core::{
    clock::Clock,
    providers::{GitHub, HookDeliveries, IssueComments},
    staging::rfc3339,
};
use sandcastle_github::Bot;
use sandcastle_local::fake_github::{BOT_LOGIN, ISSUE_REPO, USERS, router_with_app};
use serde_json::{Value, json};
use tower::ServiceExt;

const NOWHERE: &str = "http://127.0.0.1:9/github/webhook";

/// The fake GitHub at a fixed address, whose router the test may replace by
/// a fresh one (a restart that forgets every token).
struct Served {
    base: String,
    current: Arc<Mutex<axum::Router>>,
}

impl Served {
    async fn new(fake: axum::Router) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let current = Arc::new(Mutex::new(fake));
        let proxy = axum::Router::new().fallback({
            let current = current.clone();
            move |request: Request| {
                let fake = current.lock().unwrap().clone();
                async move { fake.oneshot(request).await.unwrap() }
            }
        });
        tokio::spawn(async move { axum::serve(listener, proxy).await.unwrap() });
        Self { base, current }
    }

    fn fake(&self) -> axum::Router {
        self.current.lock().unwrap().clone()
    }

    /// The fake's `/_stand/tokens`.
    async fn tokens(&self) -> Value {
        let request = Request::get("/_stand/tokens").header("accept", "application/json");
        let request = request.body(Body::empty()).unwrap();
        let answer = self.fake().oneshot(request).await.unwrap();
        serde_json::from_slice(&answer.into_body().collect().await.unwrap().to_bytes()).unwrap()
    }
}

/// The requests of a list of the page, as `METHOD path`.
fn requests(list: &Value) -> Vec<String> {
    let list = list.as_array().unwrap().iter();
    list.map(|r| r["request"].as_str().unwrap().to_owned())
        .collect()
}

/// `method path` on the fake with `Authorization: Bearer <bearer>`: its status.
async fn send(fake: &axum::Router, method: &str, path: &str, bearer: &str) -> StatusCode {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {bearer}"))
        .body(Body::empty())
        .unwrap();
    fake.clone().oneshot(request).await.unwrap().status()
}

/// The App's JWT signed with `key`, at `now`.
fn jwt(key: &str, now: Duration) -> String {
    use jsonwebtoken::{Algorithm, EncodingKey, Header};
    let now = now.as_secs();
    let claims = json!({"iat": now - 60, "exp": now + 540, "iss": APP_ID});
    let key = EncodingKey::from_rsa_pem(key.as_bytes()).unwrap();
    jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &key).unwrap()
}

#[tokio::test]
async fn a_jwt_signed_by_another_key_is_refused_and_a_token_lives_an_hour() {
    let h = Harness::new();
    let fake = router_with_app(
        demo_repos(None),
        None,
        Some(installation(NOWHERE.into())),
        h.clock.clone(),
    );
    let served = Served::new(fake).await;
    let (other, _) = sandcastle_local::secrets::app_key_pair().unwrap();
    let wrong = jwt(&other, h.clock.now());
    let lookup = "/repos/demo/hello/installation";
    let mint = "/app/installations/1/access_tokens";
    assert_eq!(
        send(&served.fake(), "GET", lookup, &wrong).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&served.fake(), "POST", mint, &wrong).await,
        StatusCode::UNAUTHORIZED
    );
    // the delivery log's routes too
    for (method, path) in [
        ("GET", "/app/hook/deliveries"),
        ("GET", "/app/hook/deliveries/1"),
        ("POST", "/app/hook/deliveries/1/attempts"),
    ] {
        let status = send(&served.fake(), method, path, &wrong).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
    assert_eq!(served.tokens().await["tokens"], json!([]), "nothing minted");

    let github = as_app(&served.base, h.clock.clone());
    assert_eq!(github.default_branch("demo/hello").await.unwrap(), "main");
    let page = served.tokens().await;
    let [token] = page["tokens"].as_array().unwrap().as_slice() else {
        panic!("{page:#}")
    };
    let now = Duration::from_secs(h.clock.now().as_secs());
    assert_eq!(token["issued_at"], rfc3339(now));
    assert_eq!(token["expires_at"], rfc3339(now + Duration::from_hours(1)));
    assert_eq!(requests(&token["reads"]), ["GET /repos/demo/hello"]);
}

/// A token is used while more than five minutes are left of it, then a new
/// one is minted before the first expires, and the next write carries it.
#[tokio::test]
async fn a_token_is_renewed_before_its_expires_at_and_a_write_after_carries_the_newer_one() {
    let h = Harness::new();
    let fake = router_with_app(
        demo_repos(None),
        None,
        Some(installation(NOWHERE.into())),
        h.clock.clone(),
    );
    let served = Served::new(fake).await;
    let bot = Bot {
        github: Arc::new(as_app(&served.base, h.clock.clone())),
        login: BOT_LOGIN.into(),
    };
    bot.post(ISSUE_REPO, 1, "first").await.unwrap();
    h.clock.advance(Duration::from_mins(54));
    bot.post(ISSUE_REPO, 1, "second, six minutes left")
        .await
        .unwrap();
    h.clock.advance(Duration::from_mins(2));
    bot.post(ISSUE_REPO, 1, "third, four minutes left")
        .await
        .unwrap();

    let page = served.tokens().await;
    let [first, second] = page["tokens"].as_array().unwrap().as_slice() else {
        panic!("{page:#}")
    };
    let comments = "POST /repos/demo/hello/issues/1/comments";
    assert_eq!(requests(&first["writes"]), [comments, comments]);
    assert_eq!(requests(&second["writes"]), [comments]);
    assert!(
        second["issued_at"].as_str() < first["expires_at"].as_str(),
        "{page:#}"
    );
    assert_eq!(page["unknown"], json!([]));
    assert_eq!(first["refused"], json!([]));
}

/// A restarted fake forgets its tokens: the product's request is answered
/// 401, and it mints anew and passes once retried. An expired token is
/// refused 401 too, the refusal recorded under it.
#[tokio::test]
async fn a_token_the_fake_forgot_or_that_expired_is_refused_and_the_product_retries_once() {
    let h = Harness::new();
    let fresh = || {
        router_with_app(
            demo_repos(None),
            None,
            Some(installation(NOWHERE.into())),
            h.clock.clone(),
        )
    };
    let served = Served::new(fresh()).await;
    let bot = Bot {
        github: Arc::new(as_app(&served.base, h.clock.clone())),
        login: BOT_LOGIN.into(),
    };
    bot.post(ISSUE_REPO, 1, "before").await.unwrap();
    *served.current.lock().unwrap() = fresh();
    let id = bot.post(ISSUE_REPO, 1, "after the restart").await.unwrap();
    let page = served.tokens().await;
    let comments = "POST /repos/demo/hello/issues/1/comments";
    assert_eq!(requests(&page["unknown"]), [comments], "refused once");
    let [token] = page["tokens"].as_array().unwrap().as_slice() else {
        panic!("{page:#}")
    };
    assert_eq!(requests(&token["writes"]), [comments], "and retried once");
    let listed = bot.comments(ISSUE_REPO, 1).await.unwrap();
    assert_eq!(listed.iter().map(|c| c.id).collect::<Vec<_>>(), [id]);

    // an expired token
    let mint = Request::post("/app/installations/1/access_tokens")
        .header(
            "authorization",
            format!("Bearer {}", jwt(&APP_KEY.0, h.clock.now())),
        )
        .body(Body::empty())
        .unwrap();
    let minted = served.fake().oneshot(mint).await.unwrap();
    let minted: Value =
        serde_json::from_slice(&minted.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let token = minted["token"].as_str().unwrap();
    h.clock.advance(Duration::from_hours(1));
    let late = send(&served.fake(), "GET", "/repos/demo/hello", token).await;
    assert_eq!(late, StatusCode::UNAUTHORIZED);
    let page = served.tokens().await;
    let last = page["tokens"].as_array().unwrap().last().unwrap();
    assert_eq!(requests(&last["refused"]), ["GET /repos/demo/hello"]);
}

/// A create by comment end to end, its execution, the reply's edit and a
/// reconciler pass, all on the App's client: the comment's permission, the
/// basis, the refs, the open pulls, the tarballs and files of the
/// execution, the control repository's config, the reply and its edit each
/// reach the fake with an installation token, and none without one.
#[tokio::test]
async fn no_request_of_serve_converge_or_reconcile_reaches_the_fake_without_a_token() {
    let h = Harness::new();
    let control = tempfile::tempdir().unwrap();
    let file = control.path().join("demo/control/main/sandcastle.yaml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, CONFIG.replace("{instance}", &h.instance)).unwrap();
    let serve = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let webhook_url = format!("http://{}/github/webhook", serve.local_addr().unwrap());
    let fake = router_with_app(
        demo_repos(Some(control.path())),
        None,
        Some(installation(webhook_url)),
        h.clock.clone(),
    );
    let served = Served::new(fake).await;
    let github = Arc::new(as_app(&served.base, h.clock.clone()));
    let ops = Arc::new(ops_on(&h, h.settings.clone(), &github));
    let (answered, mut answers) = tokio::sync::mpsc::unbounded_channel();
    let router = sandcastle_server::router(ops.clone(), KEY, None, Some(WEBHOOK_SECRET)).layer(
        axum::middleware::from_fn(move |request: Request, next: axum::middleware::Next| {
            let answered = answered.clone();
            async move {
                let response = next.run(request).await;
                answered.send(response.status()).unwrap();
                response
            }
        }),
    );
    tokio::spawn(async move { axum::serve(serve, router).await.unwrap() });

    let request = Request::post("/repos/demo/hello/issues/1/comments")
        .header("authorization", format!("Bearer {}", USERS[0].1))
        .body(Body::from(json!({"body": "sandcastle create"}).to_string()))
        .unwrap();
    let created = served.fake().oneshot(request).await.unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    // the command's delivery, and the reply's, in either order
    let mut both = [answers.recv().await.unwrap(), answers.recv().await.unwrap()];
    both.sort();
    assert_eq!(both, [StatusCode::ACCEPTED, StatusCode::NO_CONTENT]);
    let id = h.executor.last("hello-1");
    let converge = sandcastle_core::ops::Converge {
        github: github.clone(),
        ..h.converge_as(&id)
    };
    converge.run("hello-1", 1).await.unwrap();
    h.executor.kill(&id);
    ops.publish().await;
    sandcastle_server::reconcile(&ops).await;

    let page = served.tokens().await;
    assert_eq!(page["anonymous"], json!([]), "{page:#}");
    assert_eq!(page["unknown"], json!([]), "{page:#}");
    let tokens = page["tokens"].as_array().unwrap();
    let all: Vec<String> = tokens
        .iter()
        .flat_map(|t| [requests(&t["reads"]), requests(&t["writes"])].concat())
        .collect();
    for part in [
        "GET /repos/demo/hello/collaborators/demo-agent/permission",
        "GET /repos/demo/hello/issues/1",
        "GET /repos/demo/hello/commits/main",
        "GET /repos/demo/hello/pulls?state=open",
        "GET /repos/demo/infra/tarball/",
        "GET /repos/demo/control/contents/sandcastle.yaml",
        "POST /repos/demo/hello/issues/1/comments",
        "PATCH /repos/demo/hello/issues/comments/",
    ] {
        assert!(
            all.iter().any(|r| r.starts_with(part)),
            "{part} in {all:#?}"
        );
    }
}

/// A staging without a basis needs only repository reads. Observe the
/// outbound requests before the fake routes them, so even an attempted
/// workflow or repository dispatch to an unsupported endpoint is visible.
#[tokio::test]
async fn a_staging_builds_and_tears_down_without_dispatching_github_actions() {
    use common::{Extra, OnFake, call};
    use sandcastle_core::staging::Status;

    let h = Harness::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    let extra = Extra {
        gateway: Some(Box::new(move |fake| {
            axum::Router::new().fallback(move |request: Request| {
                let path = request.uri().path();
                if path.starts_with("/repos/") {
                    recorded
                        .lock()
                        .unwrap()
                        .push((request.method().clone(), path.to_owned()));
                }
                fake.clone().oneshot(request)
            })
        })),
        ..Extra::default()
    };
    let app = OnFake::serve_with(&h, h.settings.clone(), listener, extra).await;
    for (tool, expected) in [
        ("create_staging", Status::Ready),
        ("destroy_staging", Status::Destroyed),
    ] {
        let answer = call(app.router.clone(), tool, json!({"name": "demo"}))
            .await
            .unwrap();
        let seq = answer["seq"].as_u64().unwrap();
        assert_eq!(app.run(&h, "demo", seq).await.status, expected);
    }
    assert_eq!(h.builder.builds.lock().unwrap().len(), 2);
    let requests = requests.lock().unwrap();
    assert!(requests.iter().any(|(_, path)| path.contains("/tarball/")));
    for (method, path) in requests.iter() {
        assert_eq!(method, axum::http::Method::GET, "{method} {path}");
    }
}

/// A repository the App is not installed on: the create that needs it
/// fails, its error naming the installation lookup.
#[tokio::test]
async fn a_repository_the_app_is_not_installed_on_fails_the_operation_that_needed_it() {
    let config = CONFIG.replace("demo/web", "demo/gone");
    let h = Harness::with_config("test", Arc::default(), &config);
    let installed = Some(installation(NOWHERE.into()));
    let fake = router_with_app(demo_repos(None), None, installed, h.clock.clone());
    let served = Served::new(fake).await;
    let github = Arc::new(as_app(&served.base, h.clock.clone()));
    let router = sandcastle_server::router(
        Arc::new(ops_on(&h, h.settings.clone(), &github)),
        KEY,
        None,
        None,
    );
    let refused = common::call(router, "create_staging", json!({"name": "gone"})).await;
    let refused = refused.unwrap_err();
    let named = refused.contains("demo/gone") && refused.contains("installation");
    assert!(named, "{refused}");
}

/// Cloud Run's front end answers 411 to a POST that does not say its length
/// (RFC 9110 §8.6): the App's POSTs say it, `Content-Length: 0` for one
/// without a body (a redelivery); a mint's body asks for the permissions of
/// the token's use (the reads').
#[tokio::test]
async fn the_apps_posts_without_a_body_say_their_length() {
    let h = Harness::new();
    let fake = router_with_app(
        demo_repos(None),
        None,
        Some(installation(NOWHERE.into())),
        h.clock.clone(),
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let proxy = axum::Router::new().fallback({
        let seen = seen.clone();
        move |request: Request| {
            let length = request.headers().get("content-length").cloned();
            let line = format!("{} {} {length:?}", request.method(), request.uri().path());
            seen.lock().unwrap().push(line);
            let fake = fake.clone();
            async move { fake.oneshot(request).await.unwrap() }
        }
    });
    tokio::spawn(async move { axum::serve(listener, proxy).await.unwrap() });
    let github = as_app(&base, h.clock.clone());
    github.default_branch("demo/hello").await.unwrap();
    // delivery 1 does not exist: only the request matters
    let _ = github.redeliver(1).await;
    let posts: Vec<_> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.starts_with("POST"))
        .cloned()
        .collect();
    assert_eq!(
        posts,
        [
            r#"POST /app/installations/1/access_tokens Some("74")"#,
            r#"POST /app/hook/deliveries/1/attempts Some("0")"#,
        ]
    );
}
