//! The issues' comments, their deliveries, the write switch and the pages.

use serde_json::json;

use super::{super::issues::MERGED_AT, *};

/// The fake with an installation whose deliveries go nowhere (a failed
/// delivery is only logged).
fn installed() -> Router {
    installed_on(std::sync::Arc::new(
        sandcastle_core::clock::ManualClock::new(START),
    ))
}

/// The same, on `clock`.
fn installed_on(clock: std::sync::Arc<dyn sandcastle_core::clock::Clock>) -> Router {
    let installation = installation("http://127.0.0.1:9/github/webhook");
    router_with_app(demo(), None, Some(installation), clock)
}

/// A comment's `created_at` and `updated_at` are the fake's clock's, to
/// the second: the test's here, so no test waits for one.
#[tokio::test]
async fn a_comments_times_are_read_from_the_fakes_clock() {
    use sandcastle_core::{clock::ManualClock, staging::rfc3339};
    use std::time::Duration;
    let clock = std::sync::Arc::new(ManualClock::new(Duration::from_millis(1_800_000_000_400)));
    let router = installed_on(clock.clone());
    let (status, _, body) = call(
        &router,
        api("POST", COMMENTS, USERS[0].1),
        r#"{"body":"a"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: serde_json::Value = serde_json::from_str(&body).unwrap();
    let at = rfc3339(Duration::from_hours(500_000));
    assert_eq!(
        (&created["created_at"], &created["updated_at"]),
        (&json!(at), &json!(at))
    );
    clock.advance(Duration::from_secs(90));
    let path = format!("/repos/demo/hello/issues/comments/{}", created["id"]);
    let (status, _, body) = call(&router, api("PATCH", &path, USERS[0].1), r#"{"body":"b"}"#).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let edited: serde_json::Value = serde_json::from_str(&body).unwrap();
    let later = rfc3339(Duration::from_secs(1_800_000_090));
    assert_eq!(
        (&edited["created_at"], &edited["updated_at"]),
        (&json!(at), &json!(later))
    );
}

/// The issue page's form takes a chosen `created_at` (the stand's control
/// for a comment of an earlier second): the comment and its delivery carry
/// it, ids still in the order created; a malformed one is refused, nothing
/// stored.
#[tokio::test]
async fn the_page_posts_a_comment_at_a_chosen_created_at() {
    let router = installed();
    let page = String::from_utf8(get_from(router.clone(), "/demo/hello/issues/1").await.1);
    assert!(page.unwrap().contains("name=\"created_at\""));
    for at in ["2026-12-07T10:00:00Z", "2026-12-07T10:00:00.7Z"] {
        let form = format!("login=demo-agent&body=sandcastle+create&created_at={at}");
        let posted = call(&router, post("/demo/hello/issues/1"), &form).await;
        assert_eq!(posted.0, StatusCode::SEE_OTHER);
    }
    let all = listed(&router, "").await;
    let [first, second] = all.as_slice() else {
        panic!("{all:#?}")
    };
    assert!(first["id"].as_u64() < second["id"].as_u64());
    for c in [first, second] {
        assert_eq!(c["created_at"], "2026-12-07T10:00:00Z");
        let path = format!("/_stand/deliveries/{}", c["id"]);
        let (_, delivered) = get_from(router.clone(), &path).await;
        let delivered: serde_json::Value = serde_json::from_slice(&delivered).unwrap();
        assert_eq!(delivered["comment"]["created_at"], "2026-12-07T10:00:00Z");
    }
    let form = "login=demo-agent&body=b&created_at=2026-12-07+10%3A00";
    let refused = call(&router, post("/demo/hello/issues/1"), form).await;
    assert_eq!(refused.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(listed(&router, "").await.len(), 2);
}

/// Two comments of one second (demo/app.md, 5): while the API reads are
/// refused, a comment created over the API still answers its `created_at`,
/// and the form posts another at that second, a higher id.
#[tokio::test]
async fn a_comment_created_while_the_api_reads_are_refused_answers_its_created_at() {
    let router = installed();
    let reads = |form: &'static str| call(&router, post("/_stand/api-reads"), form);
    assert_eq!(reads("refused=true").await.0, StatusCode::OK);
    let (status, first) = create(&router, USERS[0].1, "sandcastle create same").await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    let at = sandcastle_core::staging::rfc3339(START);
    assert_eq!(first["created_at"], json!(at));
    let read = call(&router, api("GET", COMMENTS, USERS[0].1), "").await;
    assert_eq!(read.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(reads("refused=false").await.0, StatusCode::OK);
    let form = format!("login=demo-agent&body=sandcastle+create+same&created_at={at}");
    let posted = call(&router, post("/demo/hello/issues/1"), &form).await;
    assert_eq!(posted.0, StatusCode::SEE_OTHER);
    let all = listed(&router, "").await;
    let [stored, second] = all.as_slice() else {
        panic!("{all:#?}")
    };
    assert_eq!(
        (&stored["id"], &stored["created_at"]),
        (&first["id"], &json!(at))
    );
    assert_eq!(second["created_at"], json!(at));
    assert!(first["id"].as_u64() < second["id"].as_u64());
}

const COMMENTS: &str = "/repos/demo/hello/issues/1/comments";

async fn listed(router: &Router, query: &str) -> Vec<serde_json::Value> {
    let path = format!("{COMMENTS}{query}");
    let (status, _, body) = call(router, api("GET", &path, USERS[0].1), "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn create(router: &Router, token: &str, body: &str) -> (StatusCode, serde_json::Value) {
    let json = json!({ "body": body }).to_string();
    let (status, _, answer) = call(router, api("POST", COMMENTS, token), &json).await;
    (status, serde_json::from_str(&answer).unwrap())
}

#[tokio::test]
async fn comments_are_created_listed_in_pages_and_edited_by_their_author_alone() {
    let router = installed();
    let (status, comment) = create(&router, USERS[0].1, "first").await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(comment["user"]["login"], "demo-agent");
    assert_eq!(comment["user"]["type"], "User");
    let id = comment["id"].as_u64().unwrap();
    assert_eq!(listed(&router, "").await, std::slice::from_ref(&comment));

    let edit = |token: &'static str, body: &'static str| {
        let router = router.clone();
        async move {
            let path = format!("/repos/demo/hello/issues/comments/{id}");
            let json = json!({ "body": body }).to_string();
            call(&router, api("PATCH", &path, token), &json).await.0
        }
    };
    assert_eq!(edit(USERS[1].1, "theirs").await, StatusCode::FORBIDDEN);
    assert_eq!(edit("not a token", "x").await, StatusCode::UNAUTHORIZED);
    assert_eq!(edit(USERS[0].1, "edited").await, StatusCode::OK);
    assert_eq!(listed(&router, "").await[0]["body"], "edited");
    assert_eq!(
        create(&router, "not a token", "x").await.0,
        StatusCode::UNAUTHORIZED
    );

    for n in 2..=35 {
        create(&router, USERS[0].1, &format!("comment {n}")).await;
    }
    let page = |q: &'static str| {
        let router = router.clone();
        async move { listed(&router, q).await }
    };
    assert_eq!(page("").await.len(), 30);
    let second = page("?page=2").await;
    assert_eq!(second.len(), 5);
    assert_eq!(second[4]["body"], "comment 35");
    assert_eq!(page("?per_page=100").await.len(), 35);
    assert_eq!(page("?per_page=500&page=1").await.len(), 35);
    assert_eq!(page("?per_page=10&page=4").await[0]["body"], "comment 31");
    assert_eq!(page("?page=3").await, Vec::<serde_json::Value>::new());
}

#[tokio::test]
async fn the_installations_comments_are_the_bots_and_the_demo_bot_posts_as_a_bot() {
    let router = installed();
    let token = installation_token(&router, START).await;
    let (_, by_bot) = create(&router, &token, "a reply").await;
    assert_eq!(by_bot["user"]["login"], BOT_LOGIN);
    assert_eq!(by_bot["user"]["type"], "Bot");
    let (status, by_demo_bot) = create(&router, BOTS[0].1, "a bot's").await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(by_demo_bot["user"]["login"], "demo-bot[bot]");
    assert_eq!(by_demo_bot["user"]["type"], "Bot");
    assert_ne!(by_demo_bot["user"]["id"], by_bot["user"]["id"]);

    // the page offers the demo bot, and posts as it
    let page = String::from_utf8(get_from(router.clone(), "/demo/hello/issues/1").await.1);
    assert!(page.unwrap().contains("<option value=\"demo-bot[bot]\">"));
    let form = "login=demo-bot%5Bbot%5D&body=from+the+page";
    let posted = call(&router, post("/demo/hello/issues/1"), form).await;
    assert_eq!(posted.0, StatusCode::SEE_OTHER);
    let last = listed(&router, "").await.pop().unwrap();
    assert_eq!(
        (&last["body"], &last["user"]["type"]),
        (&json!("from the page"), &json!("Bot"))
    );
    assert_eq!(last["user"]["login"], "demo-bot[bot]");
}

/// demo/README.md's curl: a JSON body read as JSON whatever its
/// `Content-Type` (curl's `-d` alone sends a form's), as GitHub reads it.
#[tokio::test]
async fn a_comments_json_is_read_whatever_its_content_type() {
    let router = installed();
    let curl = |method: &str, path: &str, token: &str, content_type: Option<&str>| {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        match content_type {
            Some(t) => request.header(header::CONTENT_TYPE, t),
            None => request,
        }
    };
    let body = r#"{"body":"sandcastle list"}"#;
    for content_type in [None, Some("application/x-www-form-urlencoded")] {
        let request = curl("POST", COMMENTS, BOTS[0].1, content_type);
        let (status, _, created) = call(&router, request, body).await;
        assert_eq!(status, StatusCode::CREATED, "{content_type:?}: {created}");
    }
    let id = listed(&router, "").await[0]["id"].as_u64().unwrap();
    let path = format!("/repos/demo/hello/issues/comments/{id}");
    let request = curl("PATCH", &path, BOTS[0].1, Some("application/json"));
    assert_eq!(call(&router, request, body).await.0, StatusCode::OK);
    let request = curl("POST", COMMENTS, BOTS[0].1, None);
    let (status, _, answer) = call(&router, request, "body=x").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(answer.contains("Problems parsing JSON"), "{answer}");
}

#[tokio::test]
async fn each_demo_account_has_its_permission_on_every_repository_served() {
    let router = installed();
    let token = installation_token(&router, START).await;
    let read = |login: &str, repo: &str, token: &str| {
        let path = format!("/repos/{repo}/collaborators/{login}/permission");
        let request = api("GET", &path, token);
        let router = router.clone();
        async move { call(&router, request, "").await }
    };
    for (login, permission) in ISSUE_REPO_PERMISSIONS {
        let (status, _, body) = read(login, ISSUE_REPO, &token).await;
        assert_eq!(status, StatusCode::OK, "{login}");
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["permission"], permission, "{login}");
        assert_eq!(body["user"]["login"], login);
    }
    for bot in [BOT_LOGIN, BOTS[0].0] {
        let (status, _, body) = read(bot, ISSUE_REPO, USERS[0].1).await;
        assert_eq!(status, StatusCode::OK, "{bot}");
        assert!(body.contains(r#""permission":"none""#), "{body}");
    }
    assert_eq!(
        read("nobody", ISSUE_REPO, &token).await.0,
        StatusCode::NOT_FOUND
    );
    // every repository served answers alike; one not served does not
    let (status, _, body) = read("demo-reader", "demo/web", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(r#""permission":"read""#), "{body}");
    assert_eq!(
        read("demo-agent", "demo/nowhere", &token).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        read("demo-agent", ISSUE_REPO, "nope").await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn the_switch_refuses_the_bots_comment_writes_until_switched_back() {
    let router = installed();
    let token = installation_token(&router, START).await;
    let (_, reply) = create(&router, &token, "a reply").await;
    let switch = |form: &'static str| {
        let router = router.clone();
        async move { call(&router, post("/_stand/comment-writes"), form).await }
    };
    let state = || async { get_from(router.clone(), "/_stand/comment-writes").await.1 };
    assert_eq!(state().await, br#"{"refused":false}"#);
    assert_eq!(switch("refused=maybe").await.0, StatusCode::BAD_REQUEST);

    let (status, _, body) = switch("refused=true").await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, r#"{"refused":true}"#)
    );
    assert_eq!(state().await, br#"{"refused":true}"#);
    let page = get_from(router.clone(), "/demo/hello/issues/1").await.1;
    let page = String::from_utf8(page).unwrap();
    assert!(page.contains("comment writes: refused"), "{page}");
    let before = listed(&router, "").await;
    assert_eq!(
        create(&router, &token, "refused").await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let path = format!("/repos/demo/hello/issues/comments/{}", reply["id"]);
    let edit = call(&router, api("PATCH", &path, &token), r#"{"body":"x"}"#).await;
    assert_eq!(edit.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(listed(&router, "").await, before, "nothing stored");
    // only Sandcastle's writes are refused
    assert_eq!(
        create(&router, USERS[0].1, "mine").await.0,
        StatusCode::CREATED
    );

    let (status, location, _) = switch("refused=false&back=%2Fdemo%2Fhello%2Fissues%2F1").await;
    assert_eq!(
        (status, location.as_str()),
        (StatusCode::SEE_OTHER, "/demo/hello/issues/1")
    );
    let elsewhere = switch("refused=false&back=%2F%2Fevil.test").await;
    assert_eq!(elsewhere.0, StatusCode::OK);
    assert_eq!(create(&router, &token, "back").await.0, StatusCode::CREATED);
}

/// The comments of the PR `number` (or issue), created with the demo
/// account's token.
async fn comment_on(router: &Router, number: u64, body: &str) -> (StatusCode, serde_json::Value) {
    let path = format!("/repos/demo/hello/issues/{number}/comments");
    let json = json!({ "body": body }).to_string();
    let (status, _, answer) = call(router, api("POST", &path, USERS[0].1), &json).await;
    (status, serde_json::from_str(&answer).unwrap_or_default())
}

async fn delivered(router: &Router, comment: &serde_json::Value) -> serde_json::Value {
    let path = format!("/_stand/deliveries/{}", comment["id"]);
    let (status, body) = get_from(router.clone(), &path).await;
    assert_eq!(status, StatusCode::OK);
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn a_pull_requests_number_takes_comments_as_an_issues_and_another_is_404() {
    let router = installed();
    let (status, comment) = comment_on(&router, 3, "on the PR").await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(comment["html_url"].as_str().unwrap().ends_with(&format!(
        "/demo/hello/pull/3#issuecomment-{}",
        comment["id"]
    )));
    let (_, _, listed) = call(
        &router,
        api("GET", "/repos/demo/hello/issues/3/comments", USERS[0].1),
        "",
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Vec<serde_json::Value>>(&listed).unwrap(),
        [comment]
    );
    // not the issue 1's
    assert_eq!(listed_on(&router, 1).await, Vec::<serde_json::Value>::new());
    assert_eq!(comment_on(&router, 99, "x").await.0, StatusCode::NOT_FOUND);
    let path = "/repos/demo/hello/issues/99/comments";
    let (status, ..) = call(&router, api("GET", path, USERS[0].1), "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn listed_on(router: &Router, number: u64) -> Vec<serde_json::Value> {
    let path = format!("/repos/demo/hello/issues/{number}/comments");
    let (_, _, body) = call(router, api("GET", &path, USERS[0].1), "").await;
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
async fn the_delivery_of_a_pr_comment_marks_the_issue_as_a_pull_request_and_an_issues_does_not() {
    let router = installed();
    let (_, on_pr) = comment_on(&router, 3, "on the PR").await;
    let issue = &delivered(&router, &on_pr).await["issue"];
    assert_eq!(issue["number"], 3);
    assert_eq!(issue["title"], "A new greeting");
    assert_eq!(issue["state"], "open");
    assert!(
        issue["html_url"]
            .as_str()
            .unwrap()
            .ends_with("/demo/hello/pull/3")
    );
    let pull = &issue["pull_request"];
    assert!(
        pull["url"]
            .as_str()
            .unwrap()
            .ends_with("/repos/demo/hello/pulls/3")
    );
    assert!(
        pull["html_url"]
            .as_str()
            .unwrap()
            .ends_with("/demo/hello/pull/3")
    );
    assert!(
        pull["diff_url"]
            .as_str()
            .unwrap()
            .ends_with("/demo/hello/pull/3.diff")
    );
    assert!(
        pull["patch_url"]
            .as_str()
            .unwrap()
            .ends_with("/demo/hello/pull/3.patch")
    );
    assert!(pull["merged_at"].is_null());

    let (_, on_merged) = comment_on(&router, 6, "on the merged PR").await;
    let issue = &delivered(&router, &on_merged).await["issue"];
    assert_eq!(
        (&issue["state"], &issue["number"]),
        (&json!("closed"), &json!(6))
    );
    assert_eq!(issue["pull_request"]["merged_at"], MERGED_AT);
    let (_, on_closed) = comment_on(&router, 4, "on the closed PR").await;
    let issue = &delivered(&router, &on_closed).await["issue"];
    assert_eq!(issue["state"], "closed");
    assert!(issue["pull_request"]["merged_at"].is_null());

    let (_, on_issue) = comment_on(&router, 1, "on the issue").await;
    let issue = &delivered(&router, &on_issue).await["issue"];
    assert_eq!(issue["number"], 1);
    assert!(issue.get("pull_request").is_none(), "{issue}");
    assert!(
        issue["html_url"]
            .as_str()
            .unwrap()
            .ends_with("/demo/hello/issues/1")
    );
}

#[tokio::test]
async fn a_pull_requests_page_shows_its_head_and_comments_and_its_form_posts_and_goes_back() {
    let router = installed();
    let (_, reply) = comment_on(&router, 3, "a reply of Sandcastle").await;
    let (status, page) = get_from(router.clone(), "/demo/hello/pull/3").await;
    let page = String::from_utf8(page).unwrap();
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("A new greeting"), "{page}");
    assert!(page.contains("head pr-greeting, open"), "{page}");
    assert!(page.contains("a reply of Sandcastle"), "{page}");
    assert!(
        page.contains(&format!("issuecomment-{}", reply["id"])),
        "{page}"
    );
    assert!(page.contains("<option value=\"demo-bot[bot]\">"), "{page}");
    assert!(
        page.contains("name=\"back\" value=\"/demo/hello/pull/3\""),
        "{page}"
    );

    let form = "login=demo-agent&body=sandcastle+list";
    let (status, location, _) = call(&router, post("/demo/hello/pull/3"), form).await;
    assert_eq!(
        (status, location.as_str()),
        (StatusCode::SEE_OTHER, "/demo/hello/pull/3")
    );
    let last = listed_on(&router, 3).await.pop().unwrap();
    assert_eq!(
        (&last["body"], &last["user"]["login"]),
        (&json!("sandcastle list"), &json!("demo-agent"))
    );
    assert_eq!(listed_on(&router, 1).await, Vec::<serde_json::Value>::new());
    let (status, ..) = call(&router, post("/demo/hello/pull/99"), form).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        get_from(router, "/demo/hello/pull/99").await.0,
        StatusCode::NOT_FOUND
    );
}
