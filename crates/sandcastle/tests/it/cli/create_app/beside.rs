//! A second App beside the stand's own: the stand's keeps its sign-in, its
//! deliveries and its tokens, in memory and in the kept state.

use axum::{body::Bytes, http::HeaderMap};
use sandcastle_core::{providers::GitHub, store::Store, webhook::verifies};
use sandcastle_local::store::FsStore;
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;
use crate::common::{WEBHOOK_SECRET, app::as_app};

/// The address of a receiver of deliveries, and whether each was signed with
/// the secret of the stand's own App.
async fn receiver() -> (String, UnboundedReceiver<bool>) {
    let (signed, received) = tokio::sync::mpsc::unbounded_channel();
    let take = move |headers: HeaderMap, body: Bytes| {
        let given = headers["x-hub-signature-256"].to_str().unwrap();
        let _ = signed.send(verifies(WEBHOOK_SECRET.as_bytes(), &body, given));
        std::future::ready(StatusCode::OK)
    };
    let (listener, url) = listen().await;
    serve(listener, Router::new().route("/hook", post(take)));
    (format!("{url}/hook"), received)
}

/// The stand's own App at work on `fake`: a person signs in with it, a
/// comment is delivered with its secret, and its bot comments with a token
/// of its installation. The person's GitHub token.
async fn works(fake: &Fake, github: &HttpGitHub, received: &mut UnboundedReceiver<bool>) -> String {
    let back = "http://client.test/back";
    let authorize = format!(
        "{}/login/oauth/authorize?client_id={FAKE_CLIENT}&redirect_uri={back}",
        fake.base
    );
    let code = query_of(&signed_in(&authorize).await)["code"].clone();
    let form = [
        ("client_id", FAKE_CLIENT),
        ("client_secret", FAKE_SECRET),
        ("code", &code),
        ("redirect_uri", back),
    ];
    let request = http().post(format!("{}/login/oauth/access_token", fake.base));
    let request = request.header("accept", "application/json").form(&form);
    let answer: Value = request.send().await.unwrap().json().await.unwrap();
    let token = answer["access_token"].as_str().expect("a token").to_owned();
    assert_eq!(github.user(&token).await.unwrap().unwrap(), "demo-agent");

    let comments = format!("{}/repos/demo/hello/issues/1/comments", fake.base);
    let request = http().post(comments).bearer_auth(USERS[0].1);
    let request = request.body(json!({"body": "a comment"}).to_string());
    assert_eq!(request.send().await.unwrap().status(), 201);
    assert_eq!(received.recv().await, Some(true));
    github.comment("demo/hello", 1, "the bot's").await.unwrap();
    assert_eq!(received.recv().await, Some(true));
    token
}

/// The fake's kept record once its log holds `deliveries`, each kept after
/// its receiver answered; and the Apps created in it.
async fn kept(dir: &Path, deliveries: usize) -> (Value, Value) {
    let store = FsStore::open(dir).unwrap();
    loop {
        let record = store.get("state.json").unwrap().unwrap();
        let mut record: Value = serde_json::from_slice(&record.value).unwrap();
        if record["hook_log"].as_array().unwrap().len() == deliveries {
            let made = record.as_object_mut().unwrap().remove("made").unwrap();
            return (record, made);
        }
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn a_second_app_leaves_the_stands_own_as_it_was() {
    let (hook, mut received) = receiver().await;
    let state = tempfile::tempdir().unwrap();
    let start = || {
        let repos = demo_repos(None).with_state_dir(state.path()).unwrap();
        Fake::of(|clock| on_fake(repos, false, &hook, clock))
    };
    let fake = start().await;
    let github = as_app(&fake.base, fake.clock.clone());
    let token = works(&fake, &github, &mut received).await;
    let (before, none) = kept(state.path(), 2).await;
    assert_eq!(none, json!([]));

    let dir = tempfile::tempdir().unwrap();
    let args = target(&fake, "--data", dir.path());
    let (out, _) = created(&fake, &mut Web::new(&fake.base), &args, &[]).await;
    assert_eq!(out.code, 0, "{out:?}");
    let (after, made) = kept(state.path(), 2).await;
    assert_eq!(after, before);
    assert_eq!(made.as_array().unwrap().len(), 1);
    let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
    let (id, key) = (read("github-app-id"), read("github-app-key"));
    // nothing of its secrets is kept
    let made = made.to_string();
    for secret in ["github-app-client-secret", "github-webhook-secret"] {
        assert!(!made.contains(&read(secret)), "{made}");
    }
    assert!(!made.contains("PRIVATE KEY"), "{made}");

    // the token from before, and the same work again: by this fake, then by
    // one started again on its state
    assert_eq!(github.user(&token).await.unwrap().unwrap(), "demo-agent");
    works(&fake, &github, &mut received).await;
    let again = start().await;
    let github = as_app(&again.base, again.clock.clone());
    assert_eq!(github.user(&token).await.unwrap().unwrap(), "demo-agent");
    works(&again, &github, &mut received).await;
    for fake in [&fake, &again] {
        let (status, app) = app_of(fake, &id, &key).await;
        assert_eq!((status, &app["slug"]), (200, &json!("an-app")), "{app}");
        // the stand's own key is not the second App's
        assert_eq!(app_of(fake, &id, &APP_KEY.0).await.0, 401);
    }
}
