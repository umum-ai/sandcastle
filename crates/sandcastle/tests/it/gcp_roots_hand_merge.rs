//! A PR of the roots merged by hand on Google Cloud: red on the merge's
//! commit and on the PR's page, an entry in the pinned drift issue, and all
//! of them resolved once its roots are applied, with no tick.

use serde_json::{Value, json};

use crate::gcp_world::roots::{NETWORK, PLATFORM, Roots};

/// What PR `n`'s page shows under the commit `sha`.
async fn page(roots: &Roots, n: u64, sha: &str) -> String {
    let page = format!("/{PLATFORM}/pull/{n}");
    let page = roots.github("GET", &page, Value::Null).await;
    let (_, group) = page.split_once(&format!("{sha}</a><ul>")).expect(&page);
    group.split_once("</ul>").unwrap().0.to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_hand_merge_is_red_until_its_roots_are_applied() {
    let roots = Roots::flowing().await;
    let n = roots.open(NETWORK).await;
    let sha = roots.merge_by_hand(n).await;
    roots.settled().await;
    let (state, description) = roots.status_on(&sha).await;
    assert_eq!(state, "failure");
    assert_eq!(description, "Merged before its roots were applied: network");
    assert!(page(&roots, n, &sha).await.contains("failure"));
    let issue = roots.issue().await;
    let drift = roots.stored("roots/drift/demo.platform");
    assert_eq!(
        (&drift["pinned"], &drift["issue"]),
        (&json!(true), &issue["number"])
    );
    let entry = format!("`network` of {PLATFORM}#{n}");
    let body = issue["body"].as_str().unwrap();
    let (open, resolved) = body.split_once("esolved").unwrap_or((body, ""));
    assert!(open.contains(&entry), "{body}");
    assert!(!resolved.contains(&format!("{PLATFORM}#{n}")), "{body}");

    // the merge moved the base: the id approved goes void with it
    for _ in 0..2 {
        roots.approve(n).await;
        roots.settled().await;
    }
    assert_eq!(roots.states(n).await, ["network: planned"]);
    roots.apply(&roots.set(n)).await;
    roots.settled().await;
    assert_eq!(roots.status_on(&sha).await.0, "success");
    assert!(page(&roots, n, &sha).await.contains("success"));
    let issue = roots.issue().await;
    let body = issue["body"].as_str().unwrap();
    let (open, resolved) = body.split_once("esolved").expect(body);
    assert!(!open.contains(&entry), "{body}");
    assert!(resolved.contains(&format!("{PLATFORM}#{n}")), "{body}");
    assert_eq!(roots.main().await, sha, "nothing else was put on the base");
}
