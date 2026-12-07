//! The real parts against each other, in this process: a comment posted on
//! the fake GitHub is delivered, signed, to `serve`'s router, whose bot
//! (`HttpGitHub` as the App, with its installation token) reads its author's
//! permission there and posts its reply; the reply is the bot's, in the
//! issue, and its own delivery is ignored. The reply of a create is edited
//! there in place, its edits' deliveries ignored too, and an edit the fake
//! refuses is made by a later pass.

use crate::common;

use std::{path::PathBuf, sync::Arc};

use axum::{
    body::Body, extract::Request, http::StatusCode, middleware::Next, response::IntoResponse,
};
use common::{Harness, KEY, WEBHOOK_SECRET, as_app, installation};
use http_body_util::BodyExt;
use sandcastle_core::{
    ops::{Ops, Providers},
    replies,
    staging::Status,
    store::Store,
};
use sandcastle_github::{Bot, HttpGitHub};
use sandcastle_local::fake_github::{BOT_LOGIN, Repos, USERS, router_with_app};
use tower::ServiceExt;

/// The fake GitHub served with an installation delivering to `serve`'s
/// router, itself served with a bot of that installation; the status of
/// every delivery comes on the receiver as it is answered.
struct Wired {
    h: Harness,
    fake: axum::Router,
    ops: Arc<Ops>,
    answers: tokio::sync::mpsc::UnboundedReceiver<StatusCode>,
}

async fn wired() -> Wired {
    wired_through(|fake| fake).await
}

/// [`wired`], the bot reaching the fake through `gateway`.
async fn wired_through(gateway: impl FnOnce(axum::Router) -> axum::Router) -> Wired {
    let serve = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let github = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", github.local_addr().unwrap());
    let repos = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
    let webhook_url = format!("http://{}/github/webhook", serve.local_addr().unwrap());
    let h = Harness::new();
    let fake = router_with_app(
        Repos::load(&repos).unwrap(),
        None,
        Some(installation(webhook_url)),
        h.clock.clone(),
    );
    tokio::spawn({
        let fake = gateway(fake.clone());
        async move { axum::serve(github, fake).await.unwrap() }
    });

    let bot = Bot {
        github: Arc::new(as_app(&base, h.clock.clone())),
        login: BOT_LOGIN.into(),
    };
    let ops = Arc::new(h.new_ops().with_comments(Arc::new(bot)));
    // every delivery's answer, as it is sent
    let (answered, answers) = tokio::sync::mpsc::unbounded_channel();
    let router = sandcastle_server::router(ops.clone(), KEY, None, Some(WEBHOOK_SECRET)).layer(
        axum::middleware::from_fn(move |request: Request, next: Next| {
            let answered = answered.clone();
            async move {
                let response = next.run(request).await;
                answered.send(response.status()).unwrap();
                response
            }
        }),
    );
    tokio::spawn(async move { axum::serve(serve, router).await.unwrap() });
    Wired {
        h,
        fake,
        ops,
        answers,
    }
}

/// `body` posted on issue 1 as demo-agent: the comment's id.
async fn post(fake: &axum::Router, body: &str) -> String {
    let request = axum::http::Request::post("/repos/demo/hello/issues/1/comments")
        .header("authorization", format!("Bearer {}", USERS[0].1))
        .header("content-type", "application/json")
        .body(Body::from(serde_json::json!({ "body": body }).to_string()))
        .unwrap();
    let created = fake.clone().oneshot(request).await.unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: serde_json::Value =
        serde_json::from_slice(&created.into_body().collect().await.unwrap().to_bytes()).unwrap();
    created["id"].as_u64().unwrap().to_string()
}

/// The comments of issue 1 on the fake.
async fn listed(fake: &axum::Router) -> Vec<serde_json::Value> {
    let request = axum::http::Request::get("/repos/demo/hello/issues/1/comments")
        .body(Body::empty())
        .unwrap();
    let listed = fake.clone().oneshot(request).await.unwrap();
    serde_json::from_slice(&listed.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

/// Switches the fake's refusal of the bot's comment writes.
async fn refuse_writes(fake: &axum::Router, refused: bool) {
    let request = axum::http::Request::post("/_stand/comment-writes")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(format!("refused={refused}")))
        .unwrap();
    let switched = fake.clone().oneshot(request).await.unwrap();
    assert_eq!(switched.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_comment_on_the_fake_gets_the_bots_reply_whose_delivery_is_ignored() {
    let Wired {
        h,
        fake,
        mut answers,
        ..
    } = wired().await;
    let command = post(&fake, "sandcastle list").await;

    // the command's delivery, and the reply's, in either order
    let mut both = [answers.recv().await.unwrap(), answers.recv().await.unwrap()];
    both.sort();
    assert_eq!(both, [StatusCode::ACCEPTED, StatusCode::NO_CONTENT]);

    let listed = listed(&fake).await;
    let [_, reply] = listed.as_slice() else {
        panic!("{listed:#?}")
    };
    assert_eq!(reply["user"]["login"], BOT_LOGIN);
    let body = reply["body"].as_str().unwrap();
    assert!(body.starts_with("> sandcastle list\n"), "{body}");
    assert!(body.ends_with(&replies::marker(&command)), "{body}");
    let recorded = h.store.list(replies::REPLIES).unwrap();
    assert_eq!(
        recorded,
        [replies::reply_key(&command)],
        "the reply's delivery records nothing"
    );
    assert!(answers.try_recv().is_err());
}

#[tokio::test]
async fn a_creates_reply_on_the_fake_is_edited_in_place_and_an_edit_refused_is_made_later() {
    let Wired {
        h,
        fake,
        ops,
        mut answers,
    } = wired().await;
    let command = post(&fake, "sandcastle create").await;
    let mut both = [answers.recv().await.unwrap(), answers.recv().await.unwrap()];
    both.sort();
    assert_eq!(both, [StatusCode::ACCEPTED, StatusCode::NO_CONTENT]);
    let [_, posted] = listed(&fake).await.try_into().unwrap();
    assert_eq!(posted["user"]["login"], BOT_LOGIN);
    let body = posted["body"].as_str().unwrap();
    assert!(body.contains("status: converging"), "{body}");
    assert!(body.contains("basis: demo/hello#1"), "{body}");

    assert_eq!(h.run("hello-1", 1).await.status, Status::Ready);
    refuse_writes(&fake, true).await;
    assert!(ops.publish().await.is_empty(), "the edit refused");
    let [_, unchanged] = listed(&fake).await.try_into().unwrap();
    assert_eq!(unchanged, posted);
    let (_, owed) = replies::read(&*h.store, &command).unwrap().unwrap();
    assert!(!owed.shown && owed.ended);

    refuse_writes(&fake, false).await;
    let id = posted["id"].as_u64().unwrap();
    assert_eq!(
        ops.publish().await,
        [format!("reply to comment {command}: edited comment {id}")]
    );
    // the edit's delivery: ignored, nothing recorded
    assert_eq!(answers.recv().await.unwrap(), StatusCode::NO_CONTENT);
    let [_, edited] = listed(&fake).await.try_into().unwrap();
    assert_eq!(edited["id"], posted["id"]);
    let body = edited["body"].as_str().unwrap();
    assert!(body.contains("status: ready"), "{body}");
    assert!(body.ends_with(&replies::marker(&command)), "{body}");
    assert_eq!(
        h.store.list(replies::REPLIES).unwrap(),
        [replies::reply_key(&command)]
    );
    assert_eq!(ops.publish().await, [] as [String; 0]);
    assert!(answers.try_recv().is_err());
}

/// A create over MCP, its admission resolving refs over HTTP on the stand's
/// fake: `hello=#6`, its merged PR, is pinned to the PR's head, as GitHub
/// answers a merged PR (`state: closed`, `merged: true`) with its last head.
#[tokio::test]
async fn a_merged_pr_of_the_fake_is_pinned_to_its_head() {
    let github = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", github.local_addr().unwrap());
    let repos = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
    let repos = Repos::load(&repos).unwrap();
    let head = repos.resolve("demo/hello", "pr-merged").unwrap();
    assert_ne!(Some(&head), repos.resolve("demo/hello", "main").as_ref());
    let h = Harness::new();
    let fake = router_with_app(repos, None, None, h.clock.clone());
    tokio::spawn(async move { axum::serve(github, fake).await.unwrap() });

    let ops = Ops::new(
        Providers {
            settings: h.settings.clone(),
            store: h.store.clone(),
            github: Arc::new(HttpGitHub::new(&base)),
            executor: h.executor.clone(),
            images: h.images.clone(),
            builder: h.builder.clone(),
            registry: h.registry.clone(),
            state: h.iac.clone(),
            clock: h.clock.clone(),
        },
        h.executor.process(),
    );
    let ops = Arc::new(ops);
    let router = sandcastle_server::router(ops.clone(), KEY, None, None);
    let arguments = serde_json::json!({"name": "merged", "overrides": {"hello": "#6"}});
    let handle = common::call(router, "create_staging", arguments)
        .await
        .unwrap();
    assert_eq!(handle["seq"], 1);
    let hello = &ops.get("merged").unwrap().composition["hello"];
    assert_eq!((hello.requested.as_str(), &hello.sha), ("#6", &head));
}

/// A gateway's 504 to the bot's reply POST, the POST reaching GitHub only
/// later: the reply stays pending, a pass within the grace posts nothing,
/// and the comment, once it shows, is adopted by its marker.
#[tokio::test]
async fn a_post_answered_504_stays_pending_and_its_late_comment_is_adopted() {
    type Held = Arc<std::sync::Mutex<Vec<Request>>>;
    let held: Held = Arc::default();
    let gateway = {
        let held = held.clone();
        move |fake: axum::Router| {
            fake.layer(axum::middleware::from_fn(
                move |request: Request, next: Next| {
                    let held = held.clone();
                    async move {
                        if request.method() != "POST"
                            || !request.uri().path().ends_with("/comments")
                        {
                            return next.run(request).await;
                        }
                        let (mut parts, body) = request.into_parts();
                        // the route's matched path, which a new routing would see twice
                        parts.extensions.clear();
                        let body = body.collect().await.unwrap().to_bytes();
                        held.lock()
                            .unwrap()
                            .push(Request::from_parts(parts, body.into()));
                        StatusCode::GATEWAY_TIMEOUT.into_response()
                    }
                },
            ))
        }
    };
    let Wired {
        h,
        fake,
        ops,
        mut answers,
    } = wired_through(gateway).await;
    let command = post(&fake, "sandcastle list").await;
    assert_eq!(answers.recv().await.unwrap(), StatusCode::ACCEPTED);
    let (_, pending) = replies::read(&*h.store, &command).unwrap().unwrap();
    assert_eq!((pending.comment, pending.posting.is_some()), (None, true));

    h.advance(replies::POST_GRACE.as_secs() - 1);
    assert_eq!(ops.publish().await, [] as [String; 0]);
    assert_eq!(held.lock().unwrap().len(), 1, "no second POST in the grace");

    let late = held.lock().unwrap().pop().unwrap();
    let landed = fake.clone().oneshot(late).await.unwrap();
    assert_eq!(landed.status(), StatusCode::CREATED);
    assert_eq!(answers.recv().await.unwrap(), StatusCode::NO_CONTENT);
    let [_, landed] = listed(&fake).await.try_into().unwrap();
    let id = landed["id"].as_u64().unwrap();
    assert_eq!(
        ops.publish().await,
        [format!("reply to comment {command}: comment {id}")]
    );
    h.advance(replies::POST_GRACE.as_secs());
    assert_eq!(ops.publish().await, [] as [String; 0]);
    assert!(held.lock().unwrap().is_empty(), "never posted again");
    assert_eq!(listed(&fake).await.len(), 2);
}
