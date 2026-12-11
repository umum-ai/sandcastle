//! A PR's test merge, its holds, the Git database's commits read and
//! created, and a push of files to a branch.

use serde_json::{Value, json};

use super::scopes::{app_router, mint_on};
use super::*;

/// `method path` with `token` (none: anonymous) and `body`: status and JSON.
async fn json_call(
    router: &Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: &str,
) -> (StatusCode, Value) {
    let request = token.map_or_else(
        || {
            axum::http::Request::builder()
                .method(method)
                .uri(path)
                .header(header::CONTENT_TYPE, "application/json")
        },
        |token| api(method, path, token),
    );
    let (status, _, answer) = call(router, request, body).await;
    (status, serde_json::from_str(&answer).unwrap_or(Value::Null))
}

async fn read(router: &Router, path: &str) -> Value {
    let (status, value) = json_call(router, "GET", path, None, "").await;
    assert_eq!(status, StatusCode::OK, "{path}: {value}");
    value
}

async fn hold(router: &Router, how: &str) -> StatusCode {
    let path = "/_stand/repos/demo/hello/pulls/3/test-merge";
    call(router, post(path), &format!("hold={how}")).await.0
}

async fn push_main(router: &Router, greeting: &str) -> String {
    let body = json!({"files": {"greeting.txt": greeting}}).to_string();
    let path = "/_stand/repos/demo/hello/branches/main/push";
    let (status, pushed) = json_call(router, "POST", path, None, &body).await;
    assert_eq!(status, StatusCode::OK, "{pushed}");
    pushed["sha"].as_str().unwrap().to_owned()
}

/// An open PR's test merge has its base branch's commit and its head as
/// parents, and the merge of both as its tree; a hold shows it pending, or
/// frozen while the base moves on; a base changing what the head changed
/// makes it unmergeable.
#[tokio::test]
async fn a_pulls_test_merge_follows_its_base_and_head_unless_held() {
    let router = app_router();
    let pull = read(&router, "/repos/demo/hello/pulls/3").await;
    let (head, main) = (&pull["head"]["sha"], &pull["base"]["sha"]);
    assert_eq!(
        (&pull["mergeable"], &pull["mergeable_state"]),
        (&json!(true), &json!("clean"))
    );
    let merge = pull["merge_commit_sha"].as_str().unwrap().to_owned();
    let commit = read(&router, &format!("/repos/demo/hello/git/commits/{merge}")).await;
    let parents: Vec<&Value> = (commit["parents"].as_array().unwrap().iter())
        .map(|p| &p["sha"])
        .collect();
    assert_eq!(parents, [main, head]);
    let tip = read(
        &router,
        &format!("/repos/demo/hello/git/commits/{}", head.as_str().unwrap()),
    )
    .await;
    assert_eq!(commit["tree"]["sha"], tip["tree"]["sha"], "the head's tree");
    let branch = read(&router, "/repos/demo/hello/branches/main").await;
    assert_eq!(&branch["commit"]["sha"], main, "on no branch");

    assert_eq!(hold(&router, "pending").await, StatusCode::OK);
    let pull = read(&router, "/repos/demo/hello/pulls/3").await;
    assert_eq!(
        (&pull["mergeable"], &pull["merge_commit_sha"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(hold(&router, "frozen").await, StatusCode::OK);
    let moved = push_main(&router, "hello from a moved main\n").await;
    let pull = read(&router, "/repos/demo/hello/pulls/3").await;
    assert_ne!(*main, moved);
    assert_eq!(pull["base"]["sha"], *main, "the base it was opened on");
    assert_eq!(pull["merge_commit_sha"], merge.as_str(), "stale");
    assert_eq!(hold(&router, "none").await, StatusCode::OK);
    let pull = read(&router, "/repos/demo/hello/pulls/3").await;
    assert_eq!(
        (&pull["mergeable"], &pull["mergeable_state"]),
        (&json!(false), &json!("dirty")),
        "both changed greeting.txt"
    );
    assert_eq!(pull["merge_commit_sha"], Value::Null);
    assert_eq!(
        hold(&router, "later").await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

/// A commit is created only with a token whose permissions have `contents:
/// write`, of a tree and parents the fake shows; it moves no branch, and
/// the fake records the token that created it.
#[tokio::test]
async fn a_commit_is_created_with_contents_write_alone_and_moves_no_branch() {
    let router = app_router();
    let pull = read(&router, "/repos/demo/hello/pulls/3").await;
    let merge = pull["merge_commit_sha"].as_str().unwrap();
    let test = read(&router, &format!("/repos/demo/hello/git/commits/{merge}")).await;
    let (head, main) = (&pull["head"]["sha"], &pull["base"]["sha"]);
    let body = json!({"message": "m", "tree": test["tree"]["sha"], "parents": [main, head]});
    let body = body.to_string();
    let reply = mint_on(&router, 1, r#"{"permissions": {"issues": "write"}}"#).await;
    let write = mint_on(&router, 1, r#"{"permissions": {"contents": "write"}}"#).await;
    let token = |minted: &(StatusCode, Value)| minted.1["token"].as_str().unwrap().to_owned();
    let path = "/repos/demo/hello/git/commits";
    let (status, refused) = json_call(&router, "POST", path, Some(&token(&reply)), &body).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["message"], "Resource not accessible by integration");
    assert_eq!(
        json_call(&router, "POST", path, None, &body).await.0,
        StatusCode::UNAUTHORIZED
    );
    let unknown = json!({"message": "m", "tree": "0".repeat(40), "parents": [main]});
    let (status, _) = json_call(
        &router,
        "POST",
        path,
        Some(&token(&write)),
        &unknown.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, made) = json_call(&router, "POST", path, Some(&token(&write)), &body).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let sha = made["sha"].as_str().unwrap();
    assert_ne!(sha, merge);
    let read_back = read(&router, &format!("/repos/demo/hello/git/commits/{sha}")).await;
    assert_eq!(read_back, made);
    let branch = read(&router, "/repos/demo/hello/branches/main").await;
    assert_eq!(&branch["commit"]["sha"], main);
    let created = read(&router, "/_stand/git-commits").await;
    assert_eq!(
        created["created"],
        json!([{"repo": "demo/hello", "sha": sha, "tree": test["tree"]["sha"],
                "parents": [main, head], "message": "m", "token": 2}])
    );
    let tokens =
        axum::http::Request::get("/_stand/tokens").header(header::ACCEPT, "application/json");
    let tokens: Value = serde_json::from_str(&call(&router, tokens, "").await.2).unwrap();
    let first = &tokens["tokens"][0];
    assert_eq!(first["permissions"], json!({"issues": "write"}));
    assert_eq!(first["refused"][0]["covered"], false, "{tokens:#}");
    assert_eq!(
        tokens["tokens"][1]["writes"][0]["covered"], true,
        "{tokens:#}"
    );
}

/// A branch's commit reads with its parents: a loaded branch's that of the
/// branch it derives from, `main`'s none, a pushed one the commit before
/// it; `main` fast-forwarded to a branch deriving from it shares that
/// branch's commit and history, and no further where it is no ancestor.
#[tokio::test]
async fn branch_commits_read_with_their_parents_and_main_fast_forwards() {
    let router = app_router();
    let sha = |branch: &str| {
        let router = router.clone();
        let path = format!("/repos/demo/hello/branches/{branch}");
        async move { read(&router, &path).await["commit"]["sha"].clone() }
    };
    let parents = |sha: Value| {
        let router = router.clone();
        let path = format!("/repos/demo/hello/git/commits/{}", sha.as_str().unwrap());
        async move { read(&router, &path).await["parents"].clone() }
    };
    let (main, basis) = (sha("main").await, sha("pr-basis").await);
    assert_eq!(parents(main.clone()).await, json!([]));
    assert_eq!(parents(basis.clone()).await[0]["sha"], main);
    let pushed = push_main(&router, "pushed\n").await;
    assert_eq!(parents(json!(pushed)).await[0]["sha"], main);

    let path = "/_stand/repos/demo/hello/branches/main/push";
    let forward = json!({"to": "pr-basis"}).to_string();
    // main pushed is no ancestor of pr-basis
    let (status, _) = json_call(&router, "POST", path, None, &forward).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let router = app_router();
    let (status, moved) = json_call(&router, "POST", path, None, &forward).await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    let main = read(&router, "/repos/demo/hello/branches/main").await;
    let basis = read(&router, "/repos/demo/hello/branches/pr-basis").await;
    assert_eq!(moved["sha"], basis["commit"]["sha"]);
    assert_eq!(main["commit"]["sha"], basis["commit"]["sha"]);
    let (status, _) = json_call(&router, "POST", path, None, &forward).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a branch at the target already moves nowhere"
    );
    let missing = json!({"to": "nowhere"}).to_string();
    let (status, _) = json_call(&router, "POST", path, None, &missing).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A commit created is served as any commit by its SHA to a token that may
/// read the repository: `commits/{sha}` resolves it, and its tarball holds
/// the files of its tree (a test merge's: its two sides merged).
#[tokio::test]
async fn created_commit_is_served() {
    let router = app_router();
    let pull = read(&router, "/repos/demo/hello/pulls/3").await;
    let merge = pull["merge_commit_sha"].as_str().unwrap();
    let test = read(&router, &format!("/repos/demo/hello/git/commits/{merge}")).await;
    let body = json!({"message": "m", "tree": test["tree"]["sha"], "parents": [merge]});
    let write = mint_on(&router, 1, r#"{"permissions": {"contents": "write"}}"#).await;
    let write = write.1["token"].as_str().unwrap().to_owned();
    let path = "/repos/demo/hello/git/commits";
    let (status, made) = json_call(&router, "POST", path, Some(&write), &body.to_string()).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let sha = made["sha"].as_str().unwrap();

    let read_token = mint_on(&router, 1, r#"{"repositories": ["hello"]}"#).await;
    let read_token = read_token.1["token"].as_str().unwrap().to_owned();
    let path = format!("/repos/demo/hello/commits/{sha}");
    let (status, resolved) = json_call(&router, "GET", &path, Some(&read_token), "").await;
    assert_eq!(status, StatusCode::OK, "{resolved}");
    assert_eq!(resolved["sha"], sha);
    let other = mint_on(&router, 1, r#"{"repositories": ["web"]}"#).await;
    let other = other.1["token"].as_str().unwrap().to_owned();
    let (status, _) = json_call(&router, "GET", &path, Some(&other), "").await;
    assert_ne!(status, StatusCode::OK);

    let merged = tarball(router.clone(), "demo/hello", sha).await;
    // the head changed the greeting alone, the base nothing past it
    let head = tarball(router, "demo/hello", pull["head"]["sha"].as_str().unwrap()).await;
    assert_eq!(merged, head);
    assert_eq!(merged["greeting.txt"].1, "hello from pull request 3\n");
}
