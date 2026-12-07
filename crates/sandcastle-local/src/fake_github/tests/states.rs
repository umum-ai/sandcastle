//! Closing, reopening and merging the stand's issues and pull requests.

use serde_json::json;

use super::*;

async fn stand(app: &Router, path: &str) -> (StatusCode, serde_json::Value) {
    let (status, _, body) = call(app, post(&format!("/_stand/repos/{path}")), "").await;
    (status, serde_json::from_str(&body).unwrap_or_default())
}

async fn read(app: &Router, path: &str) -> serde_json::Value {
    let (status, body) = get_from(app.clone(), path).await;
    assert_eq!(status, StatusCode::OK, "{path}");
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn an_issue_is_closed_and_reopened_and_the_issues_route_shows_it() {
    let app = router(demo());
    assert_eq!(
        read(&app, "/repos/demo/hello/issues/7").await["state"],
        "open"
    );
    let (status, closed) = stand(&app, "demo/hello/issues/7/close").await;
    assert_eq!(
        (status, closed),
        (StatusCode::OK, json!({"number": 7, "state": "closed"}))
    );
    assert_eq!(
        read(&app, "/repos/demo/hello/issues/7").await["state"],
        "closed"
    );
    assert_eq!(
        read(&app, "/repos/demo/hello/issues/8").await["state"],
        "open"
    );
    let (_, reopened) = stand(&app, "demo/hello/issues/7/reopen").await;
    assert_eq!(reopened, json!({"number": 7, "state": "open"}));
    assert_eq!(
        read(&app, "/repos/demo/hello/issues/7").await["state"],
        "open"
    );
    // its page shows nothing of a head; a PR's page shows the state
    let (_, page) = get_from(app.clone(), "/demo/hello/pull/3").await;
    assert!(
        String::from_utf8(page)
            .unwrap()
            .contains("head pr-greeting, open")
    );
    stand(&app, "demo/hello/issues/3/close").await;
    let (_, page) = get_from(app.clone(), "/demo/hello/pull/3").await;
    assert!(
        String::from_utf8(page)
            .unwrap()
            .contains("head pr-greeting, closed")
    );
}

#[tokio::test]
async fn a_pr_is_closed_reopened_and_merged_and_a_merged_one_stays_closed() {
    let app = router(demo());
    // close and reopen PR 3 (a web PR has its own numbers)
    let (_, closed) = stand(&app, "demo/hello/issues/3/close").await;
    assert_eq!(
        closed,
        json!({"number": 3, "state": "closed", "merged": false})
    );
    assert_eq!(
        read(&app, "/repos/demo/hello/pulls/3").await["state"],
        "closed"
    );
    assert_eq!(
        read(&app, "/repos/demo/web/pulls/3").await["state"],
        "closed"
    );
    assert_eq!(
        read(&app, "/repos/demo/hello/issues/3").await["state"],
        "closed"
    );
    let list = read(&app, "/repos/demo/hello/pulls").await;
    let open: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["number"])
        .collect();
    assert_eq!(open, [10, 9, 5]);
    let (_, reopened) = stand(&app, "demo/hello/issues/3/reopen").await;
    assert_eq!(
        reopened,
        json!({"number": 3, "state": "open", "merged": false})
    );
    assert_eq!(
        read(&app, "/repos/demo/hello/pulls/3").await["state"],
        "open"
    );
    // merge PR 9
    let (status, merged) = stand(&app, "demo/hello/pulls/9/merge").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        merged,
        json!({"number": 9, "state": "closed", "merged": true})
    );
    let pr = read(&app, "/repos/demo/hello/pulls/9").await;
    assert_eq!(
        (&pr["state"], &pr["merged"]),
        (&json!("closed"), &json!(true))
    );
    let issue = read(&app, "/repos/demo/hello/issues/9").await;
    assert_eq!(issue["state"], "closed");
    assert!(issue["pull_request"]["merged_at"].is_string(), "{issue}");
    assert!(read(&app, "/repos/demo/hello/issues/10").await["pull_request"]["merged_at"].is_null());
    // a merged PR cannot be reopened or merged again; closing keeps it merged
    assert_eq!(
        stand(&app, "demo/hello/issues/9/reopen").await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        stand(&app, "demo/hello/pulls/9/merge").await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (_, still) = stand(&app, "demo/hello/issues/9/close").await;
    assert_eq!(still["merged"], true);
    // a closed PR cannot be merged; an issue, a missing number, no merge
    stand(&app, "demo/hello/issues/10/close").await;
    let (status, refused) = stand(&app, "demo/hello/pulls/10/merge").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(refused["message"].is_string(), "{refused}");
    for path in [
        "demo/hello/pulls/7/merge",
        "demo/hello/pulls/99/merge",
        "demo/hello/issues/99/close",
        "demo/hello/issues/99/reopen",
        "demo/web/issues/7/close",
        "demo/hello/issues/x/close",
    ] {
        assert_eq!(stand(&app, path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
}
