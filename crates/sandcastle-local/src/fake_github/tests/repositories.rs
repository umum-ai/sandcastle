//! The pages, forms, comments and deliveries of every repository the fake
//! serves, not `demo/hello` alone.

use serde_json::Value;

use super::*;

/// The fake with an installation whose deliveries go nowhere. `demo/web`
/// has a PR #1 as `demo/hello` has an issue 1.
fn with_web_pull() -> Router {
    let clock = std::sync::Arc::new(sandcastle_core::clock::ManualClock::new(START));
    let installation = installation("http://127.0.0.1:9/github/webhook");
    router_with_app(demo(), None, Some(installation), clock)
}

async fn comments_of(router: &Router, repo: &str, number: u64) -> Vec<Value> {
    let path = format!("/repos/{repo}/issues/{number}/comments");
    let (status, _, body) = call(router, api("GET", &path, USERS[0].1), "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn page_of(router: &Router, path: &str) -> String {
    String::from_utf8(get_from(router.clone(), path).await.1).unwrap()
}

/// A PR of a second repository has a page naming it, a form that posts a
/// comment onto that repository's PR, and a delivery naming that repository.
#[tokio::test]
async fn page_serves_any_repository() {
    let router = with_web_pull();
    let page = page_of(&router, "/demo/web/pull/1").await;
    assert!(page.contains("demo/web#1"), "{page}");
    assert!(page.contains("<title>An older greeting</title>"), "{page}");
    assert!(
        page.contains("name=\"back\" value=\"/demo/web/pull/1\""),
        "{page}"
    );
    let form = "login=demo-agent&body=from+the+form";
    let (status, location, _) = call(&router, post("/demo/web/pull/1"), form).await;
    assert_eq!(
        (status, location.as_str()),
        (StatusCode::SEE_OTHER, "/demo/web/pull/1")
    );
    let [comment] = comments_of(&router, "demo/web", 1)
        .await
        .try_into()
        .unwrap();
    assert_eq!(comment["body"], "from the form");
    let url = comment["url"].as_str().unwrap();
    assert!(url.ends_with(&format!(
        "/repos/demo/web/issues/comments/{}",
        comment["id"]
    )));
    let (_, delivered) = get_from(
        router.clone(),
        &format!("/_stand/deliveries/{}", comment["id"]),
    )
    .await;
    let delivered: Value = serde_json::from_slice(&delivered).unwrap();
    assert_eq!(delivered["repository"]["full_name"], "demo/web");
    assert_eq!(delivered["issue"]["title"], "An older greeting");
    assert!(
        delivered["issue"]["pull_request"]["html_url"]
            .as_str()
            .unwrap()
            .ends_with("/demo/web/pull/1")
    );
}

/// Two repositories with the same issue or PR number keep their comments
/// apart, over the API and on the pages; an edit is found by repository too.
#[tokio::test]
async fn comments_are_found_by_repository_and_number() {
    let router = with_web_pull();
    for (repo, kind, body) in [
        ("demo/web", "pull", "on web"),
        ("demo/hello", "issues", "on hello"),
    ] {
        let form = format!("login=demo-agent&body={}", body.replace(' ', "+"));
        let posted = call(&router, post(&format!("/{repo}/{kind}/1")), &form).await;
        assert_eq!(posted.0, StatusCode::SEE_OTHER);
    }
    for (repo, kind, mine, other) in [
        ("demo/web", "pull", "on web", "on hello"),
        ("demo/hello", "issues", "on hello", "on web"),
    ] {
        let listed = comments_of(&router, repo, 1).await;
        let bodies: Vec<_> = listed.iter().map(|c| c["body"].as_str().unwrap()).collect();
        assert_eq!(bodies, [mine], "{repo}");
        let page = page_of(&router, &format!("/{repo}/{kind}/1")).await;
        assert!(
            page.contains(mine) && !page.contains(other),
            "{repo}: {page}"
        );
    }
    let web = &comments_of(&router, "demo/web", 1).await[0];
    let wrong = format!("/repos/demo/hello/issues/comments/{}", web["id"]);
    let edit = call(&router, api("PATCH", &wrong, USERS[0].1), r#"{"body":"x"}"#).await;
    assert_eq!(edit.0, StatusCode::NOT_FOUND);
}

/// A `[text](url)` of an `http(s)` URL is a link on the page, but in a
/// fenced code block; any other URL, and any markup, stays escaped text.
#[tokio::test]
async fn reply_link_is_rendered() {
    let router = with_web_pull();
    let bodies = [
        "[full output](http://127.0.0.1:1/logs/x/1/abc)",
        "[bad](javascript:alert(1)) <b>x</b> [\"q](https://a.b/?q=\"&x)",
        "````text\n[code](https://in.code/x)\n```\n````\n[after](https://after.code/x)",
    ];
    for body in bodies {
        let form = format!(
            "login=demo-agent&body={}",
            (body.replace('&', "%26").replace(' ', "+")).replace('\n', "%0A")
        );
        assert_eq!(
            call(&router, post("/demo/hello/issues/1"), &form).await.0,
            StatusCode::SEE_OTHER
        );
    }
    let page = page_of(&router, "/demo/hello/issues/1").await;
    assert!(
        page.contains("<a href=\"http://127.0.0.1:1/logs/x/1/abc\">full output</a>"),
        "{page}"
    );
    assert!(!page.contains("href=\"javascript"), "{page}");
    assert!(
        page.contains("[bad](javascript:alert(1)) &lt;b&gt;x&lt;/b&gt;"),
        "{page}"
    );
    assert!(
        page.contains("<a href=\"https://a.b/?q=&quot;&amp;x\">&quot;q</a>"),
        "{page}"
    );
    assert!(page.contains("[code](https://in.code/x)"), "{page}");
    assert!(
        page.contains("<a href=\"https://after.code/x\">after</a>"),
        "{page}"
    );
}
