//! `HttpGitHub::pull_request` and `issue` against a double of GitHub's pulls
//! and issues API (`GET /repos/{owner}/{repo}/pulls/{n}`, `…/issues/{n}`),
//! served inside the test process: the head's SHA and branch, a fork told
//! from the PR's base repository, an issue told from a PR and an open one
//! from a closed one; and `open_pulls` over every page of
//! `GET /repos/{owner}/{repo}/pulls?state=open`.

use axum::{
    Json, Router,
    extract::{Path, Query},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use sandcastle_core::{
    basis::Basis,
    providers::{GitHub, Issue, PullHead},
};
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

/// The issues API of `demo/hello`: 1 an open issue, 2 a merged PR (with its
/// `pull_request`, closed), 3 an open issue whose `pull_request` is null, 4
/// deleted (410), 5 a closed issue; 500 for 7; 404 for any other number or
/// repository.
async fn issues(Path((owner, name, number)): Path<(String, String, u64)>) -> Response {
    let found = format!("{owner}/{name}") == BASE;
    let body = match number {
        1 if found => json!({"number": 1, "title": "an issue", "state": "open"}),
        2 if found => {
            json!({"number": 2, "state": "closed", "pull_request": {"url": "u", "merged_at": "2026-01-01T00:00:00Z"}})
        }
        3 if found => json!({"number": 3, "state": "open", "pull_request": null}),
        5 if found => json!({"number": 5, "state": "closed"}),
        4 if found => return StatusCode::GONE.into_response(),
        7 if found => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        _ => return (StatusCode::NOT_FOUND, Json(json!({"message": "Not Found"}))).into_response(),
    };
    Json(body).into_response()
}

async fn double() -> HttpGitHub {
    let app = Router::new()
        .route("/repos/{owner}/{repo}/pulls/{number}", get(pulls))
        .route("/repos/{owner}/{repo}/issues/{number}", get(issues))
        .route("/repos/{owner}/{repo}/pulls", get(open_pulls));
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

#[tokio::test]
async fn an_issue_read_tells_an_issue_from_a_pr_and_none_from_a_missing_one() {
    let github = double().await;
    let issue = |pull, open| Some(Issue { pull, open });
    assert_eq!(github.issue(BASE, 1).await.unwrap(), issue(false, true));
    assert_eq!(github.issue(BASE, 2).await.unwrap(), issue(true, false));
    assert_eq!(github.issue(BASE, 3).await.unwrap(), issue(false, true));
    assert_eq!(github.issue(BASE, 5).await.unwrap(), issue(false, false));
    assert_eq!(github.issue(BASE, 4).await.unwrap(), None);
    assert_eq!(github.issue(BASE, 99).await.unwrap(), None);
    assert_eq!(github.issue("demo/nope", 1).await.unwrap(), None);
    let error = github.issue(BASE, 7).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("demo/hello issues/7: 500"),
        "{error:#}"
    );
}

/// The open PRs of `demo/web`, 101 of them, in pages as GitHub serves them
/// (`per_page`, `page` from 1, newest first): the first page's 100 name the
/// basis in no closing keyword (or are forks'), and the second page holds
/// the one that closes it, PR 1; 404 for another repository; 500 unless
/// `state=open` is asked.
async fn open_pulls(
    Path((owner, name)): Path<(String, String)>,
    Query(query): Query<std::collections::BTreeMap<String, String>>,
) -> Response {
    if format!("{owner}/{name}") != "demo/web" {
        return (StatusCode::NOT_FOUND, Json(json!({"message": "Not Found"}))).into_response();
    }
    if query.get("state").map(String::as_str) != Some("open") {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let per_page: u64 = query.get("per_page").map_or(30, |p| p.parse().unwrap());
    let page: u64 = query.get("page").map_or(1, |p| p.parse().unwrap());
    let base = repo(8, "demo/web");
    let all = (1..=101_u64).rev().map(|n| {
        let fork = repo(9, "someone/web");
        let (body, head) = match n {
            1 => ("Closes demo/hello#7", &base),
            n if n % 2 == 0 => ("Closes demo/hello#7", &fork),
            _ => ("Refs demo/hello#7", &base),
        };
        let mut pull = pr(n, &format!("{n:040}"), head, &base);
        pull["body"] = json!(body);
        pull
    });
    let skip = usize::try_from((page - 1) * per_page).unwrap();
    let listed: Vec<Value> = all
        .skip(skip)
        .take(usize::try_from(per_page).unwrap())
        .collect();
    Json(listed).into_response()
}

#[tokio::test]
async fn open_pulls_reads_every_page_and_finds_the_only_linked_pr_on_the_second() {
    let github = double().await;
    let open = github.open_pulls("demo/web").await.unwrap();
    assert_eq!(open.len(), 101);
    let basis = Basis::parse("demo/hello#7").unwrap();
    let linked: Vec<_> = open
        .iter()
        .filter(|p| !p.head.fork && basis.closed_by(&p.body, "demo/web"))
        .collect();
    assert_eq!(linked.len(), 1, "{linked:?}");
    assert_eq!(linked[0].number, 1);
    assert_eq!(
        linked[0].head,
        PullHead {
            sha: format!("{:040}", 1),
            branch: "topic".into(),
            fork: false,
        }
    );
    let error = github.open_pulls("demo/nope").await.unwrap_err();
    assert!(format!("{error:#}").contains("404"), "{error:#}");
}
