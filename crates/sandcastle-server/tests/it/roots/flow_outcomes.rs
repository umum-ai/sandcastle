//! An outcome an apply recorded counts before a pass publishes it
//! (docs/root-applies.md#the-apply-run), under `serve`'s own loop: after a
//! push or a hand merge delivered while the apply stands between its two
//! roots, and after its run is killed there.

use sandcastle_core::roots::drift_read;

use crate::common::roots_world::PLATFORM;

use super::*;

use applying::shows;
use flow::{admit, approved, are, read};
use flow_world::Flow;
use holding::{holder, last_plan, pr};
use planning::{APPROVER, NET_DNS};
use unlock::comment_unlock;

/// A PR whose apply of `dns` and `network` applied `dns` and stands there:
/// the world, the PR, its set and the run.
async fn between() -> (Flow, u64, String, tokio::task::JoinHandle<()>) {
    let mut f = Flow::new(&[NET_DNS]).await;
    let n = approved(&mut f, NET_DNS.name).await;
    f.run_plan().await;
    let set = admit(&f, n).await;
    let running = f.stop_between_roots().await;
    (f, n, set, running)
}

#[tokio::test]
async fn a_push_keeps_an_applied_root() {
    let (mut f, n, set, _running) = between().await;
    let merge = f.record(n).approved.unwrap().merge.unwrap();
    // the PR changes dns no more
    f.push(NET_DNS.name, &[("roots/dns/main.tf", "# dns\n")])
        .await;
    f.push_delivered(n).await;
    let now = f.record(n);
    assert_eq!(now.roots, ["dns", "network"]);
    let [dns] = now.unmerged.as_slice() else {
        panic!("{:?}", now.unmerged)
    };
    assert_eq!(
        (&*dns.root, &dns.set, &dns.merge),
        ("dns", &set, &merge),
        "its own set and merge commit"
    );
    assert_eq!(read(&f, n).await[0], are(&[("dns", "applied_unmerged")])[0]);
}

#[tokio::test]
async fn a_hand_merge_names_the_outstanding_root_alone() {
    let (mut f, n, _, _running) = between().await;
    drift::merge_by_hand(&mut f, n).await;
    f.follow().await;
    let (_, drift) = drift_read(&*f.h.store, PLATFORM).unwrap();
    let entry = &drift.merges[&pr(n)];
    assert_eq!(entry.roots.keys().collect::<Vec<_>>(), ["network"]);
    let (_, body) = drift::issue(&f).await.expect("a drift issue");
    let line = format!("**not applied**: `network` of {}", pr(n));
    assert!(body.contains(&line), "{body}");
}

#[tokio::test]
async fn a_killed_apply_is_unlocked_and_merges() {
    let (mut f, n, _, running) = between().await;
    f.kill_apply(&running);
    f.follow().await;
    let body = f.reply(n).await;
    assert!(shows(&body, "dns", "applied"), "{body}");
    assert!(shows(&body, "network", "**apply interrupted**"), "{body}");
    assert_eq!(holder(&f, "dns"), Some(pr(n)));
    comment_unlock(&mut f, APPROVER, n, "network").await;
    f.seconds(1).await;
    assert_eq!(last_plan(&f), ["network"]);
    f.run_plan().await;
    admit(&f, n).await;
    f.run_apply().await;
    assert!(f.record(n).approved.unwrap().merged);
}
