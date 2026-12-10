//! Drift by a hand merge (docs/root-drift.md#a-pr-merged-by-hand): a PR
//! merged by someone else before its roots were applied turns its merge's
//! commit red and is recorded in the repository's one pinned drift issue,
//! until each of those roots is applied.

use std::sync::Arc;

use axum::{body::Body, http::Request};
use sandcastle_core::roots::{DRIFT_CONTEXT, drift_read};

use crate::common::{
    root_plans::FakePlans,
    roots_world::{PLATFORM, RootsWorld},
};

use super::*;

use applying::{apply_start, rest_apply, run_apply};
use holding::{NET, move_main, passes, plan_next, plan_pr, pr};
use planning::{APPROVER, NET_DNS, approve};

/// The issues of [`PLATFORM`] titled as a drift issue, as GitHub lists
/// them.
async fn issues(w: &RootsWorld) -> Vec<Value> {
    let (code, listed) = w.f.read(&format!("/repos/{PLATFORM}/issues")).await;
    assert_eq!(code, 200, "{listed}");
    let all = listed.as_array().unwrap().iter();
    all.filter(|i| i["title"].as_str().is_some_and(|t| t.contains("drift")))
        .cloned()
        .collect()
}

/// [`PLATFORM`]'s drift issue, the only one there: its number and body.
pub async fn issue(w: &RootsWorld) -> Option<(u64, String)> {
    let issues = issues(w).await;
    assert!(issues.len() < 2, "{issues:?}");
    let body = |i: &Value| i["body"].as_str().unwrap().to_owned();
    (issues.first()).map(|i| (i["number"].as_u64().unwrap(), body(i)))
}

/// The requests of `serve` that write an issue or pin one.
pub fn issue_writes(w: &RootsWorld) -> usize {
    let seen = w.seen.lock().unwrap().clone();
    let writes = (seen.iter()).filter(|s| {
        let issues = format!("/repos/{PLATFORM}/issues");
        s.path == "/graphql"
            || (s.path == issues && s.method == "POST")
            || (s.path.starts_with(&issues) && s.method == "PATCH")
    });
    writes.count()
}

/// Sandcastle's latest status on `sha`, if any: its state, description and
/// link.
pub async fn status(w: &RootsWorld, sha: &str) -> Option<(String, String, String)> {
    let path = format!("/repos/{PLATFORM}/commits/{sha}/status");
    let (code, combined) = w.f.read(&path).await;
    assert_eq!(code, 200, "{combined}");
    let statuses = combined["statuses"].as_array().unwrap().clone();
    let ours = statuses.iter().find(|s| s["context"] == DRIFT_CONTEXT)?;
    let text = |key: &str| ours[key].as_str().unwrap().to_owned();
    Some((text("state"), text("description"), text("target_url")))
}

/// What PR `n`'s page shows of [`DRIFT_CONTEXT`] under the commit `sha`,
/// its only one there, and nowhere else.
async fn shown_status(w: &RootsWorld, n: u64, sha: &str) -> String {
    let page = Request::get(format!("/{PLATFORM}/pull/{n}"));
    let page = page.body(Body::empty()).unwrap();
    let (code, page) = send(w.f.fake.clone(), page).await;
    assert_eq!(code, 200, "{page}");
    let context = format!("<b class=\"context\">{DRIFT_CONTEXT}</b>");
    assert_eq!(page.matches(&context).count(), 1, "{page}");
    let commit = format!("<li>commit <a href=\"/{PLATFORM}/commit/{sha}\">{sha}</a><ul>");
    let (_, group) = page.split_once(&commit).expect(&page);
    let (group, _) = group.split_once("</ul>").unwrap();
    assert!(group.contains(&context), "{page}");
    group.to_owned()
}

/// [`merge_as`] by a squash.
pub async fn merge_by_hand(w: &mut RootsWorld, n: u64) -> String {
    merge_as(w, n, "squash").await
}

/// Merges PR `n` onto its base on GitHub as someone, by `method`, the
/// delivery handled: the commit that merge put on the base.
async fn merge_as(w: &mut RootsWorld, n: u64, method: &str) -> String {
    let sha = merge(w, n, method).await;
    // the bot's own comments are delivered too: until this one is handled
    let recorded = |w: &RootsWorld| {
        let (_, drift) = drift_read(&*w.h.store, PLATFORM).unwrap();
        drift.merges.contains_key(&pr(n))
    };
    while !recorded(w) {
        w.f.answers.recv().await.unwrap();
    }
    sha
}

/// Merges PR `n` onto its base on GitHub as someone, by `method`: the
/// commit that merge put on the base.
pub async fn merge(w: &RootsWorld, n: u64, method: &str) -> String {
    let path = format!("/_stand/repos/{PLATFORM}/pulls/{n}/merge");
    let (code, merged) = w.post(0, &path, &json!({"merge_method": method})).await;
    assert_eq!(code, 200, "{merged}");
    let pull = w.pull(n).await;
    let sha = pull["merge_commit_sha"].as_str().unwrap().to_owned();
    assert_eq!(w.main().await, sha);
    // as GitHub leaves it: the base before the merge
    assert_ne!(pull["base"]["sha"], json!(sha));
    sha
}

/// Approves PR `n` on its current base (its id made anew by a pass that
/// finds the base moved), plans and applies it, and lets the passes record
/// it: its roots applied.
async fn apply_all(w: &mut RootsWorld, n: u64, plans: &Arc<FakePlans>) {
    if w.record(n).approved.is_none() {
        approve(w, n).await;
        w.pass().await;
        if w.record(n).approved.is_none() {
            approve(w, n).await;
        }
    }
    passes(w, 2).await;
    let set = plan_next(w, n, plans).await;
    let (code, applied) = rest_apply(w, APPROVER, &set).await;
    assert_eq!(code, 200, "{applied}");
    w.pass().await;
    assert!(run_apply(w, &apply_start(w, &set), plans).await);
    passes(w, 3).await;
}

#[tokio::test]
async fn a_hand_merge_turns_its_commit_red() {
    let mut w = RootsWorld::new(&[NET_DNS, NET], false).await;
    let plans = FakePlans::new();
    // approved and planned, never applied; its head pushed to the base, a
    // merge a pass finds
    let (n, _) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    let merged = w.record(n).head;
    move_main(&w, &json!({ "head_of": n })).await;
    passes(&w, 2).await;
    let (state, description, url) = status(&w, &merged).await.expect("a status");
    assert_eq!(state, "failure");
    assert_eq!(
        description,
        "Merged before its roots were applied: dns, network"
    );
    let (number, body) = issue(&w).await.expect("a drift issue");
    assert!(
        url.ends_with(&format!("/{PLATFORM}/issues/{number}")),
        "{url}"
    );
    assert!(
        body.contains(&format!("`dns`, `network` of {}", pr(n))),
        "{body}"
    );
    // a later commit of the base gets none
    let later = w.push("main", &[("README.md", "later\n")]).await;
    passes(&w, 3).await;
    assert_eq!(status(&w, &later).await, None);
    assert_eq!(status(&w, &merged).await.unwrap().0, "failure");
    // never approved, merged by GitHub's merge commit
    let n = w.open(NET.name).await;
    let merged = merge_as(&mut w, n, "merge").await;
    assert_eq!(w.parents(&merged).await, [later.clone(), w.record(n).head]);
    w.pass().await;
    let (state, description, _) = status(&w, &merged).await.expect("a status");
    assert_eq!(state, "failure");
    assert!(description.ends_with(": network"), "{description}");
    assert_eq!(status(&w, &later).await, None, "the base before it");
}

/// A base moved to the head of a PR never approved, no delivery of it: a
/// pass finds the merge by the PR's recorded selection.
#[tokio::test]
async fn a_pass_finds_the_hand_merge_of_an_unapproved_pr() {
    let mut w = RootsWorld::new(&[NET], false).await;
    let n = w.open(NET.name).await;
    w.pass().await;
    let head = w.record(n).head;
    assert_eq!(status(&w, &head).await, None);
    move_main(&w, &json!({ "head_of": n })).await;
    assert!(w.record(n).approved.is_none());
    w.pass().await;
    let (state, description, _) = status(&w, &head).await.expect("a status");
    assert_eq!(state, "failure");
    assert!(description.ends_with(": network"), "{description}");
    let (_, body) = issue(&w).await.expect("a drift issue");
    assert!(body.contains(&format!("`network` of {}", pr(n))), "{body}");
    assert!(body.contains(&head), "{body}");
}

#[tokio::test]
async fn one_drift_issue_per_repository() {
    let mut w = RootsWorld::new(&[NET_DNS, NET], false).await;
    let (one, two) = (w.open(NET_DNS.name).await, w.open(NET.name).await);
    let first = merge_by_hand(&mut w, one).await;
    let (code, _) = w.post(0, "/_stand/issues/drop-next", &json!({})).await;
    assert_eq!(code, 200);
    w.pass().await;
    // opened, its answer lost: the record knows no number yet
    let (number, _) = issue(&w).await.expect("a drift issue");
    let (_, drift) = drift_read(&*w.h.store, PLATFORM).unwrap();
    assert_eq!(drift.issue, None);
    w.pass().await;
    let second = merge_by_hand(&mut w, two).await;
    passes(&w, 2).await;
    let (same, body) = issue(&w).await.unwrap();
    assert_eq!(same, number);
    for part in [&pr(one), &pr(two), &first, &second] {
        assert!(body.contains(part.as_str()), "{part}: {body}");
    }
    let (_, drift) = drift_read(&*w.h.store, PLATFORM).unwrap();
    assert_eq!((drift.issue, drift.pinned), (Some(number), true));
    let writes = issue_writes(&w);
    passes(&w, 2).await;
    assert_eq!(issue_writes(&w), writes, "nothing is owed");
}

#[tokio::test]
async fn both_reporters_keep_their_entries() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    plans.drifted.lock().unwrap().push("roots/app".into());
    let n = w.open(NET_DNS.name).await;
    w.pass().await;
    let start = w.h.executor.drifts.lock().unwrap()[0].clone();
    assert!(
        w.f.drift_run(&w.h, &start, &plans)
            .run(&start.run)
            .await
            .unwrap()
    );
    merge_by_hand(&mut w, n).await;
    // two passes at once record and publish both
    tokio::join!(w.pass(), w.pass());
    w.pass().await;
    let (_, body) = issue(&w).await.expect("one drift issue");
    assert!(body.contains(&pr(n)), "{body}");
    assert!(body.contains("`app`: **drifted**"), "{body}");
}

#[tokio::test]
async fn a_refused_pin_is_retried() {
    let mut w = RootsWorld::new(&[NET], false).await;
    // three issues of others are pinned
    for other in [1, 2, 7] {
        let path = format!("/_stand/repos/{PLATFORM}/issues/{other}/pin");
        assert_eq!(w.post(0, &path, &json!({})).await.0, 200);
    }
    let n = w.open(NET.name).await;
    merge_by_hand(&mut w, n).await;
    passes(&w, 2).await;
    let (_, drift) = drift_read(&*w.h.store, PLATFORM).unwrap();
    let number = drift.issue.expect("opened all the same");
    assert!(!drift.pinned);
    let unpin = format!("/_stand/repos/{PLATFORM}/issues/1/unpin");
    assert_eq!(w.post(0, &unpin, &json!({})).await.0, 200);
    w.pass().await;
    let (_, drift) = drift_read(&*w.h.store, PLATFORM).unwrap();
    assert_eq!((drift.issue, drift.pinned), (Some(number), true));
}

#[tokio::test]
async fn a_hand_merge_is_resolved_by_its_applies() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let n = w.open(NET_DNS.name).await;
    let merged = merge_by_hand(&mut w, n).await;
    w.pass().await;
    assert_eq!(status(&w, &merged).await.unwrap().0, "failure");
    apply_all(&mut w, n, &plans).await;
    assert_eq!(status(&w, &merged).await.unwrap().0, "success");
    let (_, body) = issue(&w).await.unwrap();
    assert!(body.contains("**resolved**"), "{body}");
    assert!(!body.contains("**not applied**"), "{body}");
}

#[tokio::test]
async fn a_squash_merge_is_resolved() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let n = w.open(NET_DNS.name).await;
    let merged = merge_by_hand(&mut w, n).await;
    let base = w.push("main", &[("README.md", "later\n")]).await;
    w.pass().await;
    assert_eq!(status(&w, &merged).await.unwrap().0, "failure");
    let red = shown_status(&w, n, &merged).await;
    assert!(
        red.contains("<span class=\"state\">failure</span>"),
        "{red}"
    );
    let (number, _) = issue(&w).await.unwrap();
    let link = format!("/{PLATFORM}/issues/{number}\">Details</a>");
    assert!(
        red.contains(": dns, network ") && red.contains(&link),
        "{red}"
    );
    apply_all(&mut w, n, &plans).await;
    let green = shown_status(&w, n, &merged).await;
    assert!(
        green.contains("<span class=\"state\">success</span>"),
        "{green}"
    );
    assert!(!green.contains("failure"), "{green}");
    assert_eq!(w.main().await, base, "nothing moves the base");
    assert_eq!(status(&w, &merged).await.unwrap().0, "success");
    let head = w.pull(n).await["head"]["sha"].clone();
    assert_eq!(status(&w, head.as_str().unwrap()).await, None);
    assert_eq!(status(&w, &base).await, None);
    assert!(issue(&w).await.unwrap().1.contains("**resolved**"));
    assert!(w.record(n).approved.unwrap().merged);
}

/// A gateway's 504 to the failing status, which reaches GitHub only after
/// the roots were applied: the successful one is set after it, so it stands.
#[tokio::test]
async fn a_late_red_status_hides_no_green_one() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let n = w.open(NET_DNS.name).await;
    let merged = merge_by_hand(&mut w, n).await;
    let path = format!("/repos/{PLATFORM}/statuses/{merged}");
    let late = axum::http::StatusCode::GATEWAY_TIMEOUT;
    w.gate.answer("POST", &path, late);
    w.pass().await;
    apply_all(&mut w, n, &plans).await;
    assert!(issue(&w).await.unwrap().1.contains("**resolved**"));
    assert_eq!(status(&w, &merged).await, None, "the red one may land");
    w.land().await;
    assert_eq!(status(&w, &merged).await.unwrap().0, "failure");
    w.h.clock.advance(sandcastle_core::replies::POST_GRACE);
    w.pass().await;
    assert_eq!(status(&w, &merged).await.unwrap().0, "success");
}
