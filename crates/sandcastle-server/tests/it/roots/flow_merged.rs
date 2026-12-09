//! The hand merge the stand stopped at, to its end under `serve`'s own
//! loop (docs/root-drift.md#a-pr-merged-by-hand): #1 merged by hand while
//! #2 holds a root of it, then both planned and applied with nothing but an
//! approver's commands.

use super::*;

use drift::{issue, merge_by_hand};
use flow::{admit, approved, are, read};
use flow_world::Flow;
use holding::{NET, holder, pr};
use planning::{APPROVER, NET_DNS, approve};
use unlock::comment_unlock;

/// #2's apply of `network` under way and #1 waiting for it, #1 is
/// squash-merged; #2's apply ends (`fails`: its saved plan went stale), its
/// new id is approved and `network` unlocked: each PR gets its set and goes
/// to its merge, #1 by the approval it waited with, turning the status green and its entry resolved.
async fn to_its_end(fails: bool) {
    let mut f = Flow::new(&[NET_DNS, NET]).await;
    let two = approved(&mut f, NET.name).await;
    f.run_plan().await;
    admit(&f, two).await;
    let one = approved(&mut f, NET_DNS.name).await;
    f.run_plan().await;
    let waits = are(&[("dns", "planned"), ("network", "waiting_for_holder")]);
    assert_eq!(read(&f, one).await, waits);
    let void = f.id(two);
    let red = merge_by_hand(&mut f, one).await;
    f.follow().await;
    let (state, description, _) = drift::status(&f, &red).await.expect("a status");
    assert_eq!(
        (&*state, &*description),
        (
            "failure",
            "Merged before its roots were applied: dns, network"
        )
    );
    let (_, body) = issue(&f).await.expect("a drift issue");
    let line = format!("**not applied**: `dns`, `network` of {}", pr(one));
    assert!(body.contains(&line), "{body}");

    if fails {
        let mut failing = f.plans.apply_fails.lock().unwrap();
        failing.push("roots/network".into());
    }
    f.run_apply().await;
    f.plans.apply_fails.lock().unwrap().clear();
    assert_eq!(holder(&f, "network"), Some(pr(two)));
    assert_ne!(f.id(two), void, "its base moved");
    approve(&mut f, two).await;
    f.follow().await;
    let answer = comment_unlock(&mut f, APPROVER, two, "network").await;
    assert!(answer.contains(&format!("pr: {}", pr(two))), "{answer}");
    f.follow().await;
    f.run_plans().await;
    let both = are(&[("dns", "planned"), ("network", "planned")]);
    assert_eq!(read(&f, one).await, both);
    assert_eq!(read(&f, two).await, are(&[("network", "planned")]));

    admit(&f, one).await;
    f.run_apply().await;
    assert_eq!(drift::status(&f, &red).await.unwrap().0, "success");
    let (_, body) = issue(&f).await.unwrap();
    assert!(body.contains("**resolved**"), "{body}");
    assert!(f.record(one).approved.unwrap().merged);
    assert_eq!(f.main().await, red, "nothing moved the base");

    // #1's hold over, #2 is planned on what it applied
    f.run_plans().await;
    assert_eq!(read(&f, two).await, are(&[("network", "planned")]));
    admit(&f, two).await;
    f.run_apply().await;
    let merged = f.record(two).approved.unwrap();
    assert!(merged.merged);
    assert_eq!(f.main().await, merged.merge.unwrap());
    assert_eq!(holder(&f, "network"), None);
}

#[tokio::test]
async fn a_hand_merge_beside_an_applied_holder_goes_to_its_end() {
    to_its_end(false).await;
}

#[tokio::test]
async fn a_hand_merge_beside_a_failed_holder_goes_to_its_end() {
    to_its_end(true).await;
}
