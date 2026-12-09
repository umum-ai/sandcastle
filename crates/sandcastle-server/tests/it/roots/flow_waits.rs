//! What makes no pass before the interval under `serve`'s own loop: a run
//! that lives, a person, GitHub in error, a test merge GitHub has not
//! computed yet.

use crate::common::roots_world::PLATFORM;

use super::*;

use flow::{admit, approved, offer};
use flow_world::Flow;
use holding::{NET, last_plan};
use planning::{NET_DNS, starts};

/// Seconds go by, below the interval: no pass.
pub async fn no_pass(f: &Flow) {
    let passes = f.passes();
    assert!(passes > 0, "each pass reads the control repository");
    f.seconds(90).await;
    assert_eq!(f.passes(), passes);
}

#[tokio::test]
async fn a_live_run_makes_no_pass() {
    let mut f = Flow::new(&[NET]).await;
    // a person waited for, no run alive
    let n = f.open(NET.name).await;
    f.seconds(1).await;
    no_pass(&f).await;
    let same = approved_again(&mut f, n).await;
    assert_eq!(same, 1);
    no_pass(&f).await;
    let set = f.run_plan().await;
    assert_eq!(offer(&f, n).await, set);
    no_pass(&f).await;
}

/// Approves PR `n`: how many root runs started.
async fn approved_again(f: &mut Flow, n: u64) -> usize {
    planning::approve(f, n).await;
    f.seconds(1).await;
    starts(f).len()
}

/// The plan run ends while GitHub does not answer the read of the PR: one
/// pass tries, and the next is the interval's, also for a run found dead.
#[tokio::test]
async fn a_github_error_waits_for_the_interval() {
    let mut f = Flow::new(&[NET, NET_DNS]).await;
    let n = approved(&mut f, NET.name).await;
    let pull = format!("/repos/{PLATFORM}/pulls/{n}");
    f.down(Some(&pull));
    let before = f.passes();
    let set = f.run_plan().await;
    assert!(f.passes() > before);
    assert!(!f.reply(n).await.contains(&set));
    no_pass(&f).await;
    f.down(None);
    f.interval().await;
    assert_eq!(offer(&f, n).await, set);
    // a dead run whose token cannot be minted
    admit(&f, n).await;
    f.run_apply().await;
    let n = approved(&mut f, NET_DNS.name).await;
    f.down(Some("/app/installations/1/access_tokens"));
    f.h.executor.kill(&f.plan_start().id);
    f.follow().await;
    let runs = starts(&f).len();
    no_pass(&f).await;
    f.down(None);
    f.interval().await;
    assert_eq!(starts(&f).len(), runs + 1);
    let set = f.run_plan().await;
    assert_eq!(offer(&f, n).await, set);
}

/// #1 approved and waiting for #2, whose merge moves the base while GitHub
/// holds #1's test merge (`hold`): nothing is planned meanwhile, and the
/// first pass by the clock after GitHub computed it plans #1, with no
/// command.
async fn held(hold: &str) {
    let mut f = Flow::new(&[NET_DNS, NET]).await;
    let two = approved(&mut f, NET.name).await;
    f.run_plan().await;
    admit(&f, two).await;
    let one = approved(&mut f, NET_DNS.name).await;
    f.run_plan().await;
    f.hold(one, hold).await;
    f.run_apply().await;
    assert!(f.record(two).approved.unwrap().merged);
    let runs = starts(&f).len();
    let pr = f.record(one);
    assert_eq!(pr.base_sha, f.main().await);
    assert_eq!(pr.approved.expect("carried").merge, None);
    no_pass(&f).await;
    f.hold(one, "none").await;
    assert_eq!(starts(&f).len(), runs);
    f.interval().await;
    assert_eq!(last_plan(&f), ["dns", "network"]);
    let set = f.run_plan().await;
    assert_eq!(offer(&f, one).await, set);
    let merge = f.record(one).approved.unwrap().merge.unwrap();
    let parents = f.parents(&merge).await;
    assert_eq!(parents, [f.main().await, f.record(one).head]);
}

#[tokio::test]
async fn a_pending_test_merge_waits_for_the_interval() {
    held("pending").await;
}

#[tokio::test]
async fn a_stale_test_merge_waits_for_the_interval() {
    held("frozen").await;
}
