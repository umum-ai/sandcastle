//! `HttpGitHub::pull_request` against a double of GitHub's pulls API
//! (`GET /repos/{owner}/{repo}/pulls/{n}`), served inside the test process:
//! the head's SHA and branch, and a fork told from the PR's base repository.

use axum::{
    Json, Router,
    extract::Path,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use sandcastle_core::providers::{GitHub, PullHead};
use sandcastle_github::HttpGitHub;
use serde_json::{Value, json};

const BASE: &str = "demo/hello";

/// A repository as GitHub shapes it in a PR's `head.repo` or `base.repo`.
fn repo(id: u64, full_name: &str) -> Value {
    json!({"id": id, "full_name": full_name, "name": full_name.rsplit('/').next()})
}

fn pr(number: u64, sha: &str, head_repo: &Value, base_repo: &Value) -> Value {
    json!({
        "number": number,
        "state": "open",
        "head": {"ref": "topic", "sha": sha, "repo": head_repo},
        "base": {"ref": "main", "sha": "b".repeat(40), "repo": base_repo},
    })
}

/// The PRs of `demo/hello` (its owner and name in any case, as GitHub's
/// routes take them): 1 from the same repository, 2 from a fork, 3 from a
/// deleted fork (`head.repo` null), 4 the same repository named in another
/// case and without ids; 500 for 7; 404 for any other number.
async fn pulls(Path((owner, name, number)): Path<(String, String, u64)>) -> Response {
    if !format!("{owner}/{name}").eq_ignore_ascii_case(BASE) {
        return (StatusCode::NOT_FOUND, Json(json!({"message": "Not Found"}))).into_response();
    }
    let base = repo(7, BASE);
    let body = match number {
        1 => pr(1, &"1".repeat(40), &repo(7, "Demo/Hello"), &base),
        2 => pr(2, &"2".repeat(40), &repo(9, "someone/hello"), &base),
        3 => pr(3, &"3".repeat(40), &Value::Null, &base),
        4 => pr(
            4,
            &"4".repeat(40),
            &json!({"full_name": "DEMO/hello"}),
            &json!({"full_name": BASE}),
        ),
        7 => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        _ => return (StatusCode::NOT_FOUND, Json(json!({"message": "Not Found"}))).into_response(),
    };
    Json(body).into_response()
}

async fn double() -> HttpGitHub {
    let app = Router::new().route("/repos/{owner}/{repo}/pulls/{number}", get(pulls));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    HttpGitHub::new(&base)
}

fn head(sha: char, fork: bool) -> PullHead {
    PullHead {
        sha: sha.to_string().repeat(40),
        branch: "topic".into(),
        fork,
    }
}

#[tokio::test]
async fn a_pr_is_its_heads_sha_and_a_fork_when_its_head_repository_is_not_its_base() {
    let github = double().await;
    // the configured name in another case than GitHub's is the same repository
    for configured in [BASE, "Demo/HELLO"] {
        let got = github.pull_request(configured, 1).await.unwrap();
        assert_eq!(got, Some(head('1', false)), "{configured}");
    }
    assert_eq!(
        github.pull_request(BASE, 2).await.unwrap(),
        Some(head('2', true))
    );
    assert_eq!(
        github.pull_request(BASE, 3).await.unwrap(),
        Some(head('3', true))
    );
    assert_eq!(
        github.pull_request(BASE, 4).await.unwrap(),
        Some(head('4', false))
    );
    // no such PR, as for an issue's number: none
    assert_eq!(github.pull_request(BASE, 99).await.unwrap(), None);
    assert_eq!(github.pull_request("demo/nope", 1).await.unwrap(), None);
    // any other failure is an error naming the PR
    let error = github.pull_request(BASE, 7).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("demo/hello pulls/7: 500"),
        "{error:#}"
    );
}
