//! The roots of a PR on the fake GitHub served in this process, as the App:
//! the PR created there delivers `pull_request` `opened` to `serve`, which
//! reads the PR's files page by page through the real client and posts its
//! reply there.

use crate::common::{KEY, as_app, installation, ops_on};

use super::*;

use axum::{
    extract::Request,
    http::StatusCode,
    middleware::{Next, from_fn},
};
use http_body_util::BodyExt;
use sandcastle_local::fake_github::{BOT_LOGIN, Repos, USERS, router_with_app};
use tower::ServiceExt;

/// Writes `files` (path, contents) of `branch` of `repo` under `dir`.
fn layout(dir: &std::path::Path, repo: &str, branch: &str, files: &[(String, String)]) {
    for (path, contents) in files {
        let file = dir.join(repo).join(branch).join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, contents).unwrap();
    }
}

/// `request` to the fake: its status and JSON.
async fn fake_call(fake: &axum::Router, request: Request<axum::body::Body>) -> (StatusCode, Value) {
    let answer = fake.clone().oneshot(request).await.unwrap();
    let status = answer.status();
    let body = answer.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// A PR whose only change to a root's directory comes after a hundred other
/// files, on the second page of its files, selects that root: its one reply
/// on the fake lists it under an id bound to its head and base.
#[tokio::test]
async fn roots_pr_selection_reads_a_later_page_of_the_files() {
    let h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    let config = format!(
        "{}roots:\n  - {{name: app, repo: demo/hello, path: roots/app}}\n",
        CONFIG.replace("{instance}", &h.instance)
    );
    let control = [("sandcastle.yaml".to_owned(), config.clone())];
    layout(dir.path(), "demo/control", "main", &control);
    let main = [("roots/app/main.tf".to_owned(), "# app\n".to_owned())];
    layout(dir.path(), "demo/hello", "main", &main);
    let mut many: Vec<(String, String)> = (0..150)
        .map(|i| (format!("docs/{i:03}.md"), "x\n".to_owned()))
        .collect();
    many.push(("roots/app/main.tf".into(), "# app, changed\n".into()));
    layout(dir.path(), "demo/hello", "many", &many);
    let repos = Repos::load(dir.path()).unwrap();
    let current = sandcastle_core::control::Current {
        id: sandcastle_core::config::config_id(config.as_bytes()),
        commit: repos.resolve("demo/control", "main").unwrap(),
        content: config,
    };
    sandcastle_core::control::make_current(&*h.store, &current).unwrap();

    let serve = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/github/webhook", serve.local_addr().unwrap());
    let fake = router_with_app(repos, None, Some(installation(url)), h.clock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(axum::serve(listener, fake.clone()).into_future());
    let github = Arc::new(as_app(&base, h.clock.clone()));
    let ops = Arc::new(ops_on(&h, h.settings.clone(), &github));
    let (answered, mut answers) = tokio::sync::mpsc::unbounded_channel();
    let router = sandcastle_server::router(ops, KEY, None, Some(WEBHOOK_SECRET)).layer(from_fn(
        move |request: Request, next: Next| {
            let answered = answered.clone();
            async move {
                let response = next.run(request).await;
                let _ = answered.send(response.status());
                response
            }
        },
    ));
    tokio::spawn(axum::serve(serve, router).into_future());

    let create = Request::post("/repos/demo/hello/pulls")
        .header("authorization", format!("Bearer {}", USERS[0].1))
        .body(axum::body::Body::from(
            json!({"title": "many", "head": "many", "base": "main"}).to_string(),
        ))
        .unwrap();
    let (status, pull) = fake_call(&fake, create).await;
    assert_eq!(status, StatusCode::CREATED, "{pull}");
    let n = pull["number"].as_u64().unwrap();
    assert_eq!(answers.recv().await, Some(StatusCode::ACCEPTED));

    let head = pull["head"]["sha"].as_str().unwrap();
    let base_sha = pull["base"]["sha"].as_str().unwrap();
    let id = approval_id(&format!("demo/hello#{n}"), head, base_sha, 1);
    let list = Request::get(format!("/repos/demo/hello/issues/{n}/comments"))
        .body(axum::body::Body::empty())
        .unwrap();
    let (status, comments) = fake_call(&fake, list).await;
    assert_eq!(status, StatusCode::OK, "{comments}");
    let [comment] = comments.as_array().unwrap().as_slice() else {
        panic!("{comments}")
    };
    assert_eq!(comment["user"]["login"], BOT_LOGIN);
    let body = comment["body"].as_str().unwrap();
    assert_eq!(listed(body), ["app"], "{body}");
    assert!(body.contains(&format!("under the id `{id}`")), "{body}");
}
