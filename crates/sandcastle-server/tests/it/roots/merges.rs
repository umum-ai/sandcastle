//! The merge commit a pass makes of an approved PR: Sandcastle's own commit
//! of GitHub's test merge's tree with the approved base commit and head as
//! its parents, the base branch unmoved; a test merge of other parents or
//! a mergeability not computed yet waited for without holding up the pass;
//! an unmergeable PR answered so.

use crate::common::roots_world::{Branch, INTERVAL, PLATFORM, RootsWorld};

use super::*;

use approvals::{APP, made, shows_merge};

/// The approver on the fake.
const APPROVER: usize = 2;

/// A branch changing the root `dns`.
const DNS: Branch = Branch {
    name: "change-dns",
    base: "main",
    files: &[("roots/dns/main.tf", "# dns, changed\n")],
};

/// Approves PR `n`'s current id by comment: the id.
async fn approve(w: &mut RootsWorld, n: u64) -> String {
    let id = w.id(n);
    let command = format!("sandcastle approve {id}");
    let answer = w.comment(APPROVER, PLATFORM, n, &command).await;
    assert!(answer.contains(&id) && !answer.contains("(`"), "{answer}");
    id
}

/// The commits created for PR `n` (their message names it).
async fn made_for(w: &RootsWorld, n: u64) -> Vec<Value> {
    let created = w.created().await;
    let named = format!("{PLATFORM}#{n},");
    (created.into_iter())
        .filter(|c| c["message"].as_str().unwrap().contains(&named))
        .collect()
}

/// Asserts PR `n`'s reply waits for its merge commit and reports no
/// conflict.
async fn waits(w: &RootsWorld, n: u64) {
    let body = w.reply(n).await;
    assert!(body.contains("Sandcastle makes the merge commit"), "{body}");
    assert!(
        !body.contains("conflict") && !body.contains("cannot be merged"),
        "{body}"
    );
    assert_eq!(w.record(n).approved.unwrap().merge, None);
}

#[tokio::test]
async fn roots_merge_commit_leaves_base() {
    let mut w = RootsWorld::new(&[APP], false).await;
    let n = w.open(APP.name).await;
    let main = w.main().await;
    let id = approve(&mut w, n).await;
    w.pass().await;

    let pr = w.record(n);
    let merge = made(&w).await;
    let sha = merge["sha"].as_str().unwrap();
    assert_eq!(merge["repo"], PLATFORM);
    assert_eq!(merge["parents"], json!([main, pr.head]));
    // GitHub's test merge: its tree taken, its commit not shown
    let test = w.pull(n).await["merge_commit_sha"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(test, sha);
    let (status, test) =
        w.f.read(&format!("/repos/{PLATFORM}/git/commits/{test}"))
            .await;
    assert_eq!(status, 200, "{test}");
    assert_eq!(merge["tree"], test["tree"]["sha"]);
    assert_eq!(test["parents"][0]["sha"], main.as_str());
    assert_eq!(pr.approved.unwrap().merge.as_deref(), Some(sha));
    shows_merge(&w, n, &id, sha).await;
    // the base branch where it was; the commit on no branch
    assert_eq!(w.main().await, main);
    assert_eq!(w.pull(n).await["base"]["sha"], main.as_str());
    let (status, read) =
        w.f.read(&format!("/repos/{PLATFORM}/git/commits/{sha}"))
            .await;
    assert_eq!(
        (status.as_u16(), &read["tree"]["sha"]),
        (200, &merge["tree"])
    );
    // a later pass makes no second one
    w.pass().await;
    assert_eq!(w.created().await.len(), 1);
}

#[tokio::test]
async fn roots_stale_test_merge_ignored() {
    let mut w = RootsWorld::new(&[APP, DNS], false).await;
    let (n, other) = (w.open(APP.name).await, w.open(DNS.name).await);
    // GitHub's test merge of the first head kept as the PR moves on
    w.hold(n, "frozen").await;
    w.push_delivered(n).await;
    let pr = w.record(n);
    let stale = w.pull(n).await["merge_commit_sha"]
        .as_str()
        .unwrap()
        .to_owned();
    let (_, stale) =
        w.f.read(&format!("/repos/{PLATFORM}/git/commits/{stale}"))
            .await;
    assert_ne!(stale["parents"][1]["sha"], pr.head.as_str());
    approve(&mut w, n).await;
    approve(&mut w, other).await;

    w.pass().await;
    assert_eq!(made_for(&w, n).await, [] as [Value; 0]);
    waits(&w, n).await;
    let [ready] = made_for(&w, other).await.try_into().unwrap();
    assert_eq!(
        w.record(other).approved.unwrap().merge,
        ready["sha"].as_str().map(str::to_owned)
    );
    w.pass().await;
    assert_eq!(made_for(&w, n).await, [] as [Value; 0]);

    // GitHub catches up: a later pass makes it
    w.hold(n, "none").await;
    w.pass().await;
    let [merge] = made_for(&w, n).await.try_into().unwrap();
    assert_eq!(merge["parents"], json!([pr.base_sha, pr.head]));
}

#[tokio::test]
async fn roots_mergeability_pending_waits() {
    let mut w = RootsWorld::new(&[APP, DNS], false).await;
    let (n, other) = (w.open(APP.name).await, w.open(DNS.name).await);
    w.hold(n, "pending").await;
    assert_eq!(w.pull(n).await["mergeable"], Value::Null);
    let id = approve(&mut w, n).await;
    approve(&mut w, other).await;

    w.pass().await;
    assert_eq!(made_for(&w, n).await, [] as [Value; 0]);
    assert_eq!(made_for(&w, other).await.len(), 1);
    waits(&w, n).await;
    w.h.clock.advance(std::time::Duration::from_mins(10));
    w.pass().await;
    waits(&w, n).await;

    // computed now, on the clock: the next pass makes it
    w.h.clock.advance(std::time::Duration::from_mins(1));
    w.hold(n, "none").await;
    w.pass().await;
    let [merge] = made_for(&w, n).await.try_into().unwrap();
    shows_merge(&w, n, &id, merge["sha"].as_str().unwrap()).await;
}

#[tokio::test]
async fn roots_unmergeable_answered() {
    let mut w = RootsWorld::new(&[APP], false).await;
    // main changes the same file otherwise since the branch left it
    w.push("main", &[("roots/app/main.tf", "# app, otherwise\n")])
        .await;
    let n = w.open(APP.name).await;
    assert_eq!(w.pull(n).await["mergeable"], false);
    let id = approve(&mut w, n).await;
    w.pass().await;
    assert_eq!(w.created().await, [] as [Value; 0]);
    let approved = w.record(n).approved.unwrap();
    assert!(approved.unmergeable && approved.merge.is_none());
    let body = w.reply(n).await;
    assert!(
        body.contains(&id) && body.contains("cannot be merged onto"),
        "{body}"
    );
    assert!(!body.contains("Merge commit"), "{body}");
    w.pass().await;
    assert_eq!(w.created().await, [] as [Value; 0]);
}

/// `serve`'s background loop, waiting on the clock, runs a pass at once on
/// an approval: the merge commit is made with no interval passed.
#[tokio::test]
async fn roots_approval_starts_a_pass_of_serve() {
    let mut w = RootsWorld::new(&[APP], false).await;
    let n = w.open(APP.name).await;
    let ops = w.f.ops.clone();
    let background = tokio::spawn(async move { ops.background().await });
    // its first pass over: it waits out the config's interval
    w.h.clock.until_sleeping_for(INTERVAL).await;
    approve(&mut w, n).await;
    // the clock never moves: only the pass the approval started makes it
    while made_for(&w, n).await.is_empty() {
        tokio::task::yield_now().await;
    }
    background.abort();
}
