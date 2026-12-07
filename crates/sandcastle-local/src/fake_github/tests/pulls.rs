//! The pull requests and the pushes to their heads.

use serde_json::json;

use super::*;

async fn json_of(app: &Router, path: &str) -> (StatusCode, serde_json::Value) {
    let (status, body) = get_from(app.clone(), path).await;
    (status, serde_json::from_slice(&body).unwrap_or_default())
}

#[tokio::test]
async fn the_pulls_route_answers_the_stands_prs_as_github_and_404_for_an_issues_number() {
    let app = router(demo());
    let demo = demo();
    let main = demo.resolve("demo/hello", "main").unwrap();
    // 3: open, from the repository itself, its head greeting differently
    let (status, pr) = json_of(&app, "/repos/demo/hello/pulls/3").await;
    assert_eq!(status, StatusCode::OK);
    let head = demo.resolve("demo/hello", "pr-greeting").unwrap();
    assert_eq!(
        (pr["number"].as_u64(), &pr["state"], &pr["merged"]),
        (Some(3), &json!("open"), &json!(false))
    );
    assert_eq!(pr["head"]["sha"], head.as_str());
    assert_eq!(pr["head"]["ref"], "pr-greeting");
    assert_eq!(pr["head"]["repo"], pr["base"]["repo"]);
    assert_eq!(pr["base"]["repo"]["full_name"], "demo/hello");
    assert_eq!(pr["base"]["sha"], main.as_str());
    let greeting = |sha: String| {
        let app = app.clone();
        async move {
            tarball(app, "demo/hello", &sha).await["greeting.txt"]
                .1
                .clone()
        }
    };
    assert_eq!(greeting(head.clone()).await, "hello from pull request 3\n");
    assert_ne!(greeting(head.clone()).await, greeting(main.clone()).await);
    // 4: closed, from the repository, a head of its own
    let (_, pr) = json_of(&app, "/repos/demo/hello/pulls/4").await;
    assert_eq!(pr["state"], "closed");
    let closed = demo.resolve("demo/hello", "pr-closed").unwrap();
    assert_eq!(pr["head"]["sha"], closed.as_str());
    assert_eq!(pr["head"]["repo"], pr["base"]["repo"]);
    assert_eq!(pr["merged"], false);
    assert_eq!(greeting(closed).await, "hello from closed pull request 4\n");
    // 6: merged, so closed, from the repository, a head of its own
    let (_, pr) = json_of(&app, "/repos/demo/hello/pulls/6").await;
    assert_eq!(
        (&pr["state"], &pr["merged"]),
        (&json!("closed"), &json!(true))
    );
    let merged = demo.resolve("demo/hello", "pr-merged").unwrap();
    assert_eq!(pr["head"]["sha"], merged.as_str());
    assert_eq!(pr["head"]["repo"], pr["base"]["repo"]);
    assert_eq!(pr["base"]["sha"], main.as_str());
    assert_eq!(greeting(merged).await, "hello from merged pull request 6\n");
    // 5: from a fork, its head repository another one
    let (_, pr) = json_of(&app, "/repos/demo/hello/pulls/5").await;
    assert_eq!(
        (&pr["state"], &pr["merged"]),
        (&json!("open"), &json!(false))
    );
    assert_eq!(pr["head"]["repo"]["full_name"], "demo-fork/hello");
    assert_ne!(pr["head"]["repo"]["id"], pr["base"]["repo"]["id"]);
    assert_eq!(pr["head"]["sha"].as_str().unwrap().len(), 40);
    // an issue's number, a number of nothing, another repository: 404
    for path in [
        "/repos/demo/hello/pulls/1",
        "/repos/demo/hello/pulls/2",
        "/repos/demo/hello/pulls/99",
        "/repos/demo/hello/pulls/x",
        "/repos/demo/web/pulls/3",
    ] {
        assert_eq!(json_of(&app, path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn a_push_moves_a_prs_head_to_a_new_commit_and_every_earlier_head_stays_by_its_sha() {
    let app = router(demo());
    let push = |n: u64| {
        let app = app.clone();
        async move {
            let path = format!("/_stand/repos/demo/hello/pulls/{n}/push");
            let (status, _, body) = call(&app, post(&path), "").await;
            (status, serde_json::from_str(&body).unwrap_or(json!(null)))
        }
    };
    let first = demo().resolve("demo/hello", "pr-greeting").unwrap();
    let mut heads = vec![(first, "hello from pull request 3".to_owned())];
    for k in 1..=2 {
        let (status, pushed) = push(3).await;
        assert_eq!(status, StatusCode::OK);
        let greeting = format!("hello from pull request 3, push {k}");
        assert_eq!(pushed["greeting"], greeting.as_str());
        assert_eq!(pushed["ref"], "pr-greeting");
        let sha = pushed["sha"].as_str().unwrap().to_owned();
        // the PR and its branch name the new head
        let (_, pr) = json_of(&app, "/repos/demo/hello/pulls/3").await;
        assert_eq!(pr["head"]["sha"], sha.as_str());
        let (_, branch) = json_of(&app, "/repos/demo/hello/branches/pr-greeting").await;
        assert_eq!(branch["commit"]["sha"], sha.as_str());
        heads.push((sha, greeting));
    }
    // each head, new or earlier, resolves and is fetched by its SHA
    for (sha, greeting) in &heads {
        let (_, commit) = json_of(&app, &format!("/repos/demo/hello/commits/{sha}")).await;
        assert_eq!(commit["sha"], sha.as_str());
        let files = tarball(app.clone(), "demo/hello", sha).await;
        assert_eq!(files["greeting.txt"].1, format!("{greeting}\n"));
        assert!(files.contains_key("Dockerfile"));
    }
    let mut shas: Vec<_> = heads.iter().map(|(sha, _)| sha).collect();
    shas.dedup();
    assert_eq!(shas.len(), 3);
    // a fork's head is not here; no PR, no push
    assert_eq!(push(5).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(push(1).await.0, StatusCode::NOT_FOUND);
    // main did not move
    let (_, pr) = json_of(&app, "/repos/demo/hello/pulls/4").await;
    let main = demo().resolve("demo/hello", "main").unwrap();
    assert_eq!(pr["base"]["sha"], main.as_str());
}

#[tokio::test]
async fn the_issues_route_answers_the_stands_issues_and_prs_and_404_for_any_other() {
    let app = router(demo());
    let (status, issue) = json_of(&app, "/repos/demo/hello/issues/1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(issue["number"], 1);
    assert!(issue.get("pull_request").is_none(), "{issue}");
    for number in [3, 4, 5, 6] {
        let (status, pr) = json_of(&app, &format!("/repos/demo/hello/issues/{number}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(pr["number"], number);
        assert!(pr["pull_request"]["url"].is_string(), "{pr}");
    }
    for path in [
        "/repos/demo/hello/issues/999",
        "/repos/demo/web/issues/1",
        "/repos/demo/hello/issues/x",
    ] {
        assert_eq!(json_of(&app, path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
}
