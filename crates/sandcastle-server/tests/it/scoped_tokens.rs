//! The execution's GitHub token, against the fake GitHub served in this
//! process: the App mints a token that reads the contents of some
//! repositories and nothing else; a client holding it (`with_token`) reads
//! those, sends nothing for any other and never acts as the App.

use crate::common;

use std::sync::Arc;

use axum::{body::Body, extract::Request};
use common::{as_app, demo_repos, installation};
use http_body_util::BodyExt;
use sandcastle_core::{
    clock::ManualClock,
    providers::{GitHub, RepoTokens},
};
use sandcastle_github::HttpGitHub;
use sandcastle_local::fake_github::{ISSUE_REPO, router_with_app};
use serde_json::{Value, json};
use tower::ServiceExt;

/// The fake GitHub with the App installed, served on a loopback listener:
/// its router and its base.
async fn served(clock: Arc<ManualClock>) -> (axum::Router, String) {
    let fake = router_with_app(
        demo_repos(None),
        None,
        Some(installation("http://127.0.0.1:9/github/webhook".into())),
        clock,
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = fake.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (fake, base)
}

/// The fake's `/_stand/tokens`: the JSON, or the page.
async fn tokens(fake: &axum::Router, json: bool) -> String {
    let mut request = Request::get("/_stand/tokens");
    if json {
        request = request.header("accept", "application/json");
    }
    let answer = fake.clone().oneshot(request.body(Body::empty()).unwrap());
    let body = answer.await.unwrap().into_body().collect().await.unwrap();
    String::from_utf8(body.to_bytes().to_vec()).unwrap()
}

fn repos(names: &[&str]) -> Vec<String> {
    names.iter().map(|&n| n.to_owned()).collect()
}

/// A token minted for `demo/hello` reads it; GitHub refuses it `demo/web`
/// (404) and a comment on `demo/hello` (403); the page shows its scope and
/// the repository it read.
#[tokio::test]
async fn a_read_token_reads_its_repositories_and_nothing_else() {
    let clock = Arc::new(ManualClock::new(std::time::Duration::from_hours(500_000)));
    let (fake, base) = served(clock.clone()).await;
    let app = as_app(&base, clock);
    let hello = repos(&[ISSUE_REPO]);
    let token = app.read_token(&hello).await.unwrap();

    // a client that claims demo/web too, to see GitHub's own answer there
    let both = repos(&[ISSUE_REPO, "demo/web"]);
    let github = HttpGitHub::new(&base).with_token(Some(token), both);
    assert_eq!(github.default_branch(ISSUE_REPO).await.unwrap(), "main");
    let main = github.resolve(ISSUE_REPO, "main").await.unwrap().unwrap();
    let dir = tempfile::tempdir().unwrap();
    github.fetch(ISSUE_REPO, &main, dir.path()).await.unwrap();
    let web = format!("{:#}", github.default_branch("demo/web").await.unwrap_err());
    assert!(web.contains("404"), "{web}");
    let write = format!(
        "{:#}",
        github.comment(ISSUE_REPO, 1, "x").await.unwrap_err()
    );
    assert!(write.contains("403"), "{write}");

    let page: Value = serde_json::from_str(&tokens(&fake, true).await).unwrap();
    let [scoped] = page["tokens"].as_array().unwrap().as_slice() else {
        panic!("{page:#}")
    };
    assert_eq!(
        scoped["scope"],
        json!({"repositories": [ISSUE_REPO], "permissions": {"contents": "read"}})
    );
    assert_eq!(scoped["repos_read"], json!([ISSUE_REPO]));
    let refused = scoped["refused"].as_array().unwrap().iter();
    let refused: Vec<u64> = refused.map(|r| r["status"].as_u64().unwrap()).collect();
    assert_eq!(refused, [404, 403]);
    let html = tokens(&fake, false).await;
    assert!(html.contains("Scope: repositories demo/hello; permissions contents: read"));
    assert!(html.contains("Repositories read: demo/hello<"), "{html}");

    // a mint for nothing is refused before GitHub is asked
    assert!(app.read_token(&[]).await.is_err());
    // only the App mints
    assert!(HttpGitHub::new(&base).read_token(&hello).await.is_err());
}

/// A `with_token` client sends nothing for a repository its token does not
/// cover, nor for any without a token, and never mints as the App; `covers`
/// is the subset test, in any case.
#[tokio::test]
async fn a_client_with_a_token_refuses_what_it_does_not_cover_before_sending() {
    let clock = Arc::new(ManualClock::new(std::time::Duration::from_hours(500_000)));
    let (fake, base) = served(clock.clone()).await;
    let token = as_app(&base, clock)
        .read_token(&repos(&[ISSUE_REPO]))
        .await
        .unwrap();
    let before = tokens(&fake, true).await;

    let github = HttpGitHub::new(&base).with_token(Some(token), repos(&["Demo/Hello"]));
    let error = format!("{:#}", github.default_branch("demo/web").await.unwrap_err());
    assert!(
        error.contains("this execution has no GitHub token for demo/web"),
        "{error}"
    );
    let none = HttpGitHub::new(&base).with_token(None, Vec::new());
    let error = format!("{:#}", none.default_branch(ISSUE_REPO).await.unwrap_err());
    assert!(error.contains("no GitHub token for demo/hello"), "{error}");
    assert_eq!(
        tokens(&fake, true).await,
        before,
        "nothing sent, nothing minted"
    );
    // the one covered repository, named in another case, is read
    assert_eq!(github.default_branch(ISSUE_REPO).await.unwrap(), "main");

    assert!(github.covers(&repos(&["demo/hello"])));
    assert!(github.covers(&[]));
    assert!(!github.covers(&repos(&["demo/hello", "demo/web"])));
    assert!(none.covers(&[]));
    assert!(!none.covers(&repos(&["demo/hello"])));
    assert!(HttpGitHub::new(&base).covers(&repos(&["demo/hello", "demo/web"])));
}
