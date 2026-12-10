//! A failed apply is unlocked, planned again and merged
//! (docs/root-locks.md#unlock): a root whose apply failed, by the tool's
//! error or a saved plan gone stale, stays held, the reply naming the
//! command that goes on; an approver's `unlock-root` plans it again with no
//! push, what was applied stays applied, and the flow goes on to the
//! dependent root and the merge. A moved base and a push meanwhile behave
//! as they do for an interrupted apply; a closed PR is not planned again.

use std::sync::Arc;

use crate::common::{
    root_plans::FakePlans,
    roots_world::{PLATFORM, RootsWorld},
};

use super::*;

use applying::{applied, apply_start, rest_apply, run_apply, shows};
use holding::{ALL, close, hold, holder, last_plan, passes, plan_next, plan_pr, pr};
use planning::{APPROVER, approve, published};
use unlock::{comment_unlock, rest_unlock};

/// The line of a reply at `network`, whose apply failed.
const WAY_ON: &str = "**apply failed**: held, it keeps this pull request from merging until an \
                      approver's `sandcastle unlock-root demo/hello network` plans it again";

/// Why an apply of `network` fails.
#[derive(Clone, Copy, PartialEq)]
enum Why {
    Tool,
    Stale,
}

/// A PR of `dns`, `network` and `app`, its first set applied: `dns` applied,
/// `network` failed, whatever made it fail gone since.
async fn failed(why: Why) -> (RootsWorld, Arc<FakePlans>, u64, String) {
    let mut w = RootsWorld::new(&[ALL]).await;
    let plans = FakePlans::new();
    let (n, set) = plan_pr(&mut w, ALL.name, &plans).await;
    match why {
        Why::Tool => (plans.apply_fails.lock().unwrap()).push("roots/network".into()),
        Why::Stale => plans.change("roots/network"),
    }
    let body = applied(&mut w, n, &set, &plans).await;
    plans.apply_fails.lock().unwrap().clear();
    assert!(shows(&body, "dns", "applied"), "{body}");
    assert!(shows(&body, "network", WAY_ON), "{body}");
    assert_eq!(body.contains("Saved plan is stale"), why == Why::Stale);
    // nothing runs for it by itself
    passes(&w, 2).await;
    assert_eq!(holder(&w, "network"), Some(pr(n)));
    assert_eq!(last_plan(&w), ["dns", "network"]);
    (w, plans, n, set)
}

/// Applies the set due and gives the id of the one after it.
async fn apply_next(w: &RootsWorld, n: u64, set: &str, plans: &Arc<FakePlans>) {
    let (code, admitted) = rest_apply(w, APPROVER, set).await;
    assert_eq!(code, 200, "{admitted}");
    w.pass().await;
    assert!(run_apply(w, &apply_start(w, set), plans).await);
    published(w, n).await;
}

/// `network` planned again alone, applied, then `app`, then the merge.
async fn to_the_merge(w: &RootsWorld, n: u64, first: &str, plans: &Arc<FakePlans>) {
    w.pass().await;
    assert_eq!(last_plan(w), ["network"]);
    let second = plan_next(w, n, plans).await;
    assert_ne!(second, first);
    apply_next(w, n, &second, plans).await;
    assert_eq!(last_plan(w), ["app"]);
    let third = plan_next(w, n, plans).await;
    apply_next(w, n, &third, plans).await;
    passes(w, 3).await;
    assert!(w.record(n).approved.unwrap().merged);
    assert_eq!(holder(w, "network"), None);
    let of = |root: &str| {
        let applies = plans.applies().into_iter();
        applies.filter(|a| a.request.dir.ends_with(root)).count()
    };
    let applies = ["roots/dns", "roots/network", "roots/app"].map(of);
    assert_eq!(applies, [1, 2, 1], "the applied root is not applied again");
}

#[tokio::test]
async fn a_failed_apply_is_unlocked_planned_again_and_merged() {
    let (w, plans, n, set) = failed(Why::Tool).await;
    let (code, released) = rest_unlock(&w, APPROVER, "network", None).await;
    assert_eq!(code, 200, "{released}");
    assert_eq!(released["replanned"], json!(true), "{released}");
    let body = w.reply(n).await;
    assert!(
        body.contains("planned again for this pull request"),
        "{body}"
    );
    assert!(!body.contains("`sandcastle unlock-root"), "{body}");
    to_the_merge(&w, n, &set, &plans).await;
}

#[tokio::test]
async fn a_stale_saved_plan_is_unlocked_by_comment_planned_again_and_merged() {
    let (mut w, plans, n, set) = failed(Why::Stale).await;
    let answer = comment_unlock(&mut w, APPROVER, n, "network").await;
    assert!(answer.contains("replanned: true"), "{answer}");
    to_the_merge(&w, n, &set, &plans).await;
}

/// As for an interrupted apply: the approval is carried by the unlock over a
/// moved base, where what was applied on the old one is applied again.
#[tokio::test]
async fn a_failed_root_waits_for_its_unlock_over_a_moved_base() {
    let (w, plans, n, _) = failed(Why::Tool).await;
    w.push("main", &[("README.md", "someone else's commit\n")])
        .await;
    passes(&w, 2).await;
    let body = published(&w, n).await;
    assert!(body.contains("`network`: **apply failed**"), "{body}");
    assert!(
        body.contains("`sandcastle unlock-root demo/hello network`"),
        "{body}"
    );
    let (_, status) = status::status(&w, APPROVER, n).await;
    assert_eq!(
        holding::root_of(&status, "network")["state"],
        json!("failed")
    );
    let (code, _) = rest_unlock(&w, APPROVER, "network", None).await;
    assert_eq!(code, 200);
    passes(&w, 2).await;
    let planned = last_plan(&w);
    assert!(planned.contains(&"network".to_owned()), "{planned:?}");
    let next = plan_next(&w, n, &plans).await;
    apply_next(&w, n, &next, &plans).await;
    assert!(shows(&published(&w, n).await, "network", "applied"));
}

/// As for an interrupted apply: a push asks for an approval, and the failed
/// root, selected still, waits for its unlock too.
#[tokio::test]
async fn a_failed_root_waits_for_its_unlock_over_a_push() {
    let (mut w, plans, n, _) = failed(Why::Tool).await;
    w.push_delivered(n).await;
    approve(&mut w, n).await;
    passes(&w, 2).await;
    assert_eq!(last_plan(&w), ["dns"]);
    plan_next(&w, n, &plans).await;
    let (code, released) = rest_unlock(&w, APPROVER, "network", None).await;
    assert_eq!((code, &released["replanned"]), (200, &json!(true)));
    passes(&w, 2).await;
    assert_eq!(last_plan(&w), ["dns", "network"]);
}

#[tokio::test]
async fn a_closed_prs_failed_root_is_released_and_not_planned_again() {
    let (w, _, n, set) = failed(Why::Tool).await;
    close(&w, n).await;
    passes(&w, 2).await;
    let body = w.reply(n).await;
    assert!(
        body.contains("`sandcastle unlock-root demo/hello network` releases it"),
        "{body}"
    );
    let (code, released) = rest_unlock(&w, APPROVER, "network", None).await;
    assert_eq!((code, &released["replanned"]), (200, &json!(false)));
    passes(&w, 3).await;
    assert_eq!(last_plan(&w), ["dns", "network"]);
    assert_eq!(w.record(n).approved.unwrap().sets.last().unwrap().id, set);
}
