//! The pull requests and the pushes to their heads.

use serde_json::json;

use super::*;

async fn json_of(app: &Router, path: &str) -> (StatusCode, serde_json::Value) {
    let (status, body) = get_from(app.clone(), path).await;
    (status, serde_json::from_slice(&body).unwrap_or_default())
}

/// `#11` was merged and its head branch deleted: the branch resolves to
/// nothing, while the PR's last head commit is read by its SHA, as GitHub
/// keeps `refs/pull/N/head`, and the PR's page says the branch is gone.
#[tokio::test]
async fn a_merged_pr_whose_head_branch_was_deleted_keeps_its_last_head_by_sha() {
    let app = router(demo());
    let (status, pr) = json_of(&app, "/repos/demo/hello/pulls/11").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&pr["state"], &pr["merged"], &pr["head"]["ref"]),
        (&json!("closed"), &json!(true), &json!("pr-deleted"))
    );
    let sha = pr["head"]["sha"].as_str().unwrap().to_owned();
    assert_eq!(sha.len(), 40);
    for path in [
        "/repos/demo/hello/branches/pr-deleted",
        "/codeload/demo/hello/legacy.tar.gz/pr-deleted",
    ] {
        assert_eq!(
            get_from(app.clone(), path).await.0,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    let (status, _) = json_of(&app, "/repos/demo/hello/commits/pr-deleted").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, commit) = json_of(&app, &format!("/repos/demo/hello/commits/{sha}")).await;
    assert_eq!((status, &commit["sha"]), (StatusCode::OK, &json!(sha)));
    let files = tarball(app.clone(), "demo/hello", &sha).await;
    assert_eq!(
        files["greeting.txt"].1,
        "hello from merged pull request 11, its branch deleted\n"
    );
    // closed PRs are listed with it; its page shows the branch gone and
    // the PR merged
    let (_, closed) = json_of(&app, "/repos/demo/hello/pulls?state=closed").await;
    assert!(closed.as_array().unwrap().iter().any(|p| p["number"] == 11));
    let (_, page) = get_from(app, "/demo/hello/pull/11").await;
    let page = String::from_utf8(page).unwrap();
    assert!(page.contains("head pr-deleted (deleted), merged"), "{page}");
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
        "/repos/demo/web/pulls/6",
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
    for number in [3, 4, 5, 6, 9, 10] {
        let (status, pr) = json_of(&app, &format!("/repos/demo/hello/issues/{number}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(pr["number"], number);
        assert!(pr["pull_request"]["url"].is_string(), "{pr}");
    }
    for path in [
        "/repos/demo/hello/issues/999",
        "/repos/demo/web/issues/6",
        "/repos/demo/web/issues/7",
        "/repos/demo/hello/issues/x",
    ] {
        assert_eq!(json_of(&app, path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
}

fn numbers(list: &serde_json::Value) -> Vec<u64> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|p| p["number"].as_u64().unwrap())
        .collect()
}

async fn link_of(app: &Router, path: &str) -> Option<String> {
    let request = axum::http::Request::get(path).body(Body::empty()).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let link = response.headers().get(header::LINK);
    link.map(|l| l.to_str().unwrap().to_owned())
}

#[tokio::test]
async fn the_open_list_of_a_repository_is_newest_first_in_pages_with_a_link_to_the_next() {
    let app = router(demo());
    let (status, web) = json_of(&app, "/repos/demo/web/pulls?state=open").await;
    assert_eq!(status, StatusCode::OK);
    // 3 is closed and 4 merged: out; 5 is a fork's, open: in
    assert_eq!(numbers(&web), [5, 2, 1]);
    assert_eq!(web[2]["body"], "Closes demo/hello#7");
    assert_eq!(
        web[1]["body"],
        "Adds a newer greeting.\n\ncloses demo/hello#7"
    );
    assert_eq!(web[0]["head"]["repo"]["full_name"], "demo-fork/web");
    assert_eq!(web[0]["head"]["ref"], "patch-8");
    // the default state is open, and the list is shaped as the single answer
    let (_, same) = json_of(&app, "/repos/demo/web/pulls").await;
    assert_eq!(same, web);
    let (_, one) = json_of(&app, "/repos/demo/web/pulls/2").await;
    assert_eq!(web[1], one);
    let (_, all) = json_of(&app, "/repos/demo/web/pulls?state=all").await;
    assert_eq!(numbers(&all), [5, 4, 3, 2, 1]);
    let (_, closed) = json_of(&app, "/repos/demo/web/pulls?state=closed").await;
    assert_eq!(numbers(&closed), [4, 3]);
    let (_, hello) = json_of(&app, "/repos/demo/hello/pulls").await;
    assert_eq!(numbers(&hello), [10, 9, 5, 3]);
    assert_eq!(hello[0]["body"], "Fixes #9");
    // pages
    let first = "/repos/demo/web/pulls?per_page=1";
    let (_, page) = json_of(&app, first).await;
    assert_eq!(numbers(&page), [5]);
    let link = link_of(&app, first).await.unwrap();
    assert!(
        link.contains("pulls?state=open&per_page=1&page=2>; rel=\"next\""),
        "{link}"
    );
    assert!(link.contains("page=3>; rel=\"last\""), "{link}");
    assert!(
        link.starts_with("<http://127.0.0.1/repos/demo/web/"),
        "{link}"
    );
    let (_, page) = json_of(&app, "/repos/demo/web/pulls?per_page=1&page=3").await;
    assert_eq!(numbers(&page), [1]);
    assert_eq!(
        link_of(&app, "/repos/demo/web/pulls?per_page=1&page=3").await,
        None
    );
    assert_eq!(link_of(&app, "/repos/demo/web/pulls").await, None);
    // a known repository without PRs, an unknown one, a bad state
    let (status, none) = json_of(&app, "/repos/demo/site/pulls").await;
    assert_eq!((status, none), (StatusCode::OK, json!([])));
    for (path, expected) in [
        ("/repos/demo/nothing/pulls", StatusCode::NOT_FOUND),
        (
            "/repos/demo/web/pulls?state=x",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        assert_eq!(json_of(&app, path).await.0, expected, "{path}");
    }
}
