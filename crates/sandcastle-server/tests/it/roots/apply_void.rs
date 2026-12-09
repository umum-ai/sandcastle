//! Plan sets made void (PRD §14, docs/roots.md): a push to the PR, or its
//! base branch moved, voids its approval and every set of it; an apply of
//! such a set is refused, and one admitted before the PR moved is started
//! by no pass, which reads the PR's live head and base first.

use crate::common::{root_plans::FakePlans, roots_world::RootsWorld};

use super::*;

use applying::{applies, apply_by_comment, nothing_applied, planned, rest_apply};
use planning::{APPROVER, NET_DNS};

/// An apply of `set` on PR `n` by comment and over REST is refused
/// `void_plan_set`, and nothing is applied.
async fn refused_void(w: &mut RootsWorld, n: u64, set: &str, plans: &FakePlans) {
    let before = w.reply(n).await;
    let answer = apply_by_comment(w, APPROVER, n, set).await;
    assert!(answer.contains("(`void_plan_set`)"), "{answer}");
    let (status, refused) = rest_apply(w, APPROVER, set).await;
    assert_eq!((status, &refused["code"]), (409, &json!("void_plan_set")));
    nothing_applied(w, n, &before, plans).await;
}

#[tokio::test]
async fn apply_of_set_voided_by_push_refused() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    w.push_delivered(n).await;
    let body = w.reply(n).await;
    assert!(body.contains(&format!("~~`{set}`~~")), "{body}");
    refused_void(&mut w, n, &set, &plans).await;
}

/// Moves `main` on, delivering nothing: its new SHA.
async fn move_base(w: &RootsWorld) -> String {
    w.push("main", &[("README.md", "the base moved on\n")])
        .await
}

#[tokio::test]
async fn apply_of_set_voided_by_moved_base_refused() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    let old = w.id(n);
    let base = move_base(&w).await;
    // the next pass finds it: the selection taken again on the new base
    w.pass().await;
    let pr = w.record(n);
    let new = pr.approval.clone().unwrap();
    assert_ne!(new, old);
    assert_eq!(pr.base_sha, base);
    assert_eq!(pr.void_sets, std::slice::from_ref(&set));
    let body = w.reply(n).await;
    for shown in [
        format!("~~`{set}`~~"),
        format!("~~`{old}`~~"),
        format!("approval under the id `{new}`"),
    ] {
        assert!(body.contains(&shown), "{shown}: {body}");
    }
    assert!(!body.contains("Plan set `"), "{body}");
    refused_void(&mut w, n, &set, &plans).await;
}

#[tokio::test]
async fn admitted_apply_of_moved_pr_applies_nothing() {
    // a push whose delivery has not come yet: nothing starts, nothing is
    // published under the old head
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    let before = w.reply(n).await;
    let answer = apply_by_comment(&mut w, APPROVER, n, &set).await;
    assert!(!answer.contains("(`"), "{answer}");
    w.push(NET_DNS.name, &[("roots/dns/more.tf", "# more\n")])
        .await;
    for _ in 0..2 {
        w.pass().await;
    }
    assert!(applies(&w).is_empty());
    assert!(plans.applies().is_empty());
    assert_eq!(w.reply(n).await, before);

    // a moved base: the set shown void with the new id
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    let old = w.id(n);
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    move_base(&w).await;
    w.pass().await;
    w.pass().await;
    assert!(applies(&w).is_empty());
    assert!(plans.applies().is_empty());
    let new = w.id(n);
    assert_ne!(new, old);
    let body = w.reply(n).await;
    assert!(body.contains(&format!("~~`{set}`~~")), "{body}");
    assert!(
        body.contains(&format!("approval under the id `{new}`")),
        "{body}"
    );
}
