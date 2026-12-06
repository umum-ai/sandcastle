//! The real parts against each other, in this process: a comment posted on
//! the fake GitHub is delivered, signed, to `serve`'s router, whose bot
//! (`HttpGitHub` with the installation's token) reads its author's
//! permission there and posts its reply; the reply is the bot's, in the
//! issue, and its own delivery is ignored.

use crate::common;

use std::{path::PathBuf, sync::Arc};

use axum::{body::Body, extract::Request, http::StatusCode, middleware::Next};
use common::{Harness, KEY, WEBHOOK_SECRET};
use http_body_util::BodyExt;
use sandcastle_core::{replies, store::Store};
use sandcastle_github::{Bot, HttpGitHub};
use sandcastle_local::fake_github::{BOT_LOGIN, Installation, Repos, USERS, router_with_app};
use tower::ServiceExt;

#[tokio::test]
async fn a_comment_on_the_fake_gets_the_bots_reply_whose_delivery_is_ignored() {
    const TOKEN: &str = "the bot's token";
    let serve = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let github = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", github.local_addr().unwrap());
    let repos = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/repos");
    let installation = Installation {
        webhook_url: format!("http://{}/github/webhook", serve.local_addr().unwrap()),
        webhook_secret: WEBHOOK_SECRET.into(),
        token: TOKEN.into(),
    };
    let fake = router_with_app(Repos::load(&repos).unwrap(), None, Some(installation));
    tokio::spawn({
        let fake = fake.clone();
        async move { axum::serve(github, fake).await.unwrap() }
    });

    let h = Harness::new();
    let bot = Bot {
        github: HttpGitHub::new(&base),
        token: TOKEN.into(),
        login: BOT_LOGIN.into(),
    };
    let ops = Arc::new(h.new_ops().with_comments(Arc::new(bot)));
    // every delivery's answer, as it is sent
    let (answered, mut answers) = tokio::sync::mpsc::unbounded_channel();
    let router = sandcastle_server::router(ops, KEY, None, Some(WEBHOOK_SECRET)).layer(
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

    let comments = "/repos/demo/hello/issues/1/comments";
    let request = axum::http::Request::post(comments)
        .header("authorization", format!("Bearer {}", USERS[0].1))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"body":"sandcastle list"}"#))
        .unwrap();
    let created = fake.clone().oneshot(request).await.unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: serde_json::Value =
        serde_json::from_slice(&created.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let command = created["id"].as_u64().unwrap().to_string();

    // the command's delivery, and the reply's, in either order
    let mut both = [answers.recv().await.unwrap(), answers.recv().await.unwrap()];
    both.sort();
    assert_eq!(both, [StatusCode::ACCEPTED, StatusCode::NO_CONTENT]);

    let listed = axum::http::Request::get(comments)
        .body(Body::empty())
        .unwrap();
    let listed = fake.oneshot(listed).await.unwrap();
    let listed: Vec<serde_json::Value> =
        serde_json::from_slice(&listed.into_body().collect().await.unwrap().to_bytes()).unwrap();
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
