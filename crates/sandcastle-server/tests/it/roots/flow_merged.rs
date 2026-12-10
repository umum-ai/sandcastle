//! The hand merge the stand stopped at, to its end under `serve`'s own
//! loop (docs/root-drift.md#a-pr-merged-by-hand), on the PRs of the stand
//! (demo/roots.md): #1 merged by hand while #2 holds its root, then both
//! planned and applied with nothing but an approver's commands.

use crate::common::roots_world::Branch;

use super::*;

use applying::shows;
use drift::{issue, merge_by_hand};
use flow::{admit, approved, are, read};
use flow_world::Flow;
use holding::{holder, last_plan, pr};
use planning::{APPROVER, NET_APP, approve, starts};
use unlock::comment_unlock;

/// The stand's #1: the change of `network` that its #2 ([`NET_APP`]) makes
/// too.
const ONE: Branch = Branch {
    name: "change-network",
    base: "main",
    files: &[("roots/network/main.tf", "# network, changed\n")],
};

/// #2's apply of `network` ends (`fails`: its saved plan went stale) and
/// shows its outcome, the root held still and `app` planned once it may be.
async fn ends_two(f: &Flow, two: u64, fails: bool) {
    if fails {
        let mut failing = f.plans.apply_fails.lock().unwrap();
        failing.push("roots/network".into());
    }
    f.run_apply().await;
    f.plans.apply_fails.lock().unwrap().clear();
    let ended = if fails {
        [("network", "failed"), ("app", "waiting_for_upstream")]
    } else {
        f.run_plan().await;
        [("network", "applied"), ("app", "planned")]
    };
    assert_eq!(read(f, two).await, are(&ended));
    assert_eq!(holder(f, "network"), Some(pr(two)));
}

/// Where #2's apply of `network` is when #1 is merged by hand.
#[derive(Clone, Copy, PartialEq)]
enum Two {
    Applied,
    Failed,
    Applying,
}

/// While #1 waits for #2's `network`, whose apply is at `at`, #1 is
/// squash-merged, #2's new id approved and `network` unlocked: each PR gets
/// its set and goes to its merge, #1 by the approval it waited with,
/// turning the status green and its entry resolved.
async fn to_its_end(at: Two) {
    let mut f = Flow::new(&[ONE, NET_APP]).await;
    let two = approved(&mut f, NET_APP.name).await;
    f.run_plan().await;
    admit(&f, two).await;
    let one = f.open(ONE.name).await;
    let before = starts(&f).len();
    approve(&mut f, one).await;
    f.seconds(1).await;
    let waits = are(&[("network", "waiting_for_holder")]);
    assert_eq!(read(&f, one).await, waits);
    assert_eq!(starts(&f).len(), before, "nothing of #1 to plan");

    if at != Two::Applying {
        ends_two(&f, two, at == Two::Failed).await;
        assert_eq!(read(&f, one).await, waits);
    }

    let void = f.id(two);
    let red = merge_by_hand(&mut f, one).await;
    f.follow().await;
    let (state, description, _) = drift::status(&f, &red).await.expect("a status");
    assert_eq!(
        (&*state, &*description),
        ("failure", "Merged before its roots were applied: network")
    );
    let (_, body) = issue(&f).await.expect("a drift issue");
    let line = format!("**not applied**: `network` of {}", pr(one));
    assert!(body.contains(&line), "{body}");
    assert_eq!(holder(&f, "network"), Some(pr(two)));

    if at == Two::Applying {
        f.run_apply().await;
    }
    assert_ne!(f.id(two), void, "its base moved");
    approve(&mut f, two).await;
    f.follow().await;
    let answer = comment_unlock(&mut f, APPROVER, two, "network").await;
    assert!(answer.contains(&format!("pr: {}", pr(two))), "{answer}");
    f.follow().await;
    f.run_plans().await;
    assert_eq!(read(&f, one).await, are(&[("network", "planned")]));
    let planned = are(&[("network", "planned"), ("app", "waiting_for_upstream")]);
    assert_eq!(read(&f, two).await, planned);

    admit(&f, one).await;
    f.run_apply().await;
    assert_eq!(drift::status(&f, &red).await.unwrap().0, "success");
    let (_, body) = issue(&f).await.unwrap();
    assert!(body.contains("**resolved**"), "{body}");
    assert!(f.record(one).approved.unwrap().merged);
    assert_eq!(f.main().await, red, "nothing moved the base");

    // #1's hold over, #2 is planned on what it applied, root by root
    f.run_plans().await;
    assert_eq!(read(&f, two).await, planned);
    admit(&f, two).await;
    f.run_apply().await;
    assert!(shows(&f.reply(two).await, "network", "applied"));
    assert_eq!(last_plan(&f), ["app"]);
    f.run_plan().await;
    admit(&f, two).await;
    f.run_apply().await;
    let merged = f.record(two).approved.unwrap();
    assert!(merged.merged);
    assert_eq!(f.main().await, merged.merge.unwrap());
    assert_eq!(holder(&f, "network"), None);
}

#[tokio::test]
async fn a_hand_merge_beside_an_applied_holder_goes_to_its_end() {
    to_its_end(Two::Applied).await;
}

#[tokio::test]
async fn a_hand_merge_beside_a_failed_holder_goes_to_its_end() {
    to_its_end(Two::Failed).await;
}

#[tokio::test]
async fn a_hand_merge_during_the_holders_apply_goes_to_its_end() {
    to_its_end(Two::Applying).await;
}
