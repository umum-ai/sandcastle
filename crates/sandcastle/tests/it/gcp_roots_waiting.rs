//! A PR of the roots on Google Cloud that waits for another's hold is planned
//! once that PR is merged, with no command and no tick, also when GitHub has
//! not computed its mergeability at the first read.

use sandcastle_core::roots::{LAG, LAGS};

use crate::gcp_world::roots::{NETWORK, NETWORK_APP, Roots};

/// #1 of [`NETWORK`] at its apply, held midway, and #2 of [`NETWORK_APP`]
/// approved and waiting for it, GitHub computing its test merge still from
/// the moment the apply goes on: the two, and #2's root runs by then.
async fn advanced(roots: &Roots) -> (u64, u64, usize) {
    let one = roots.open(NETWORK).await;
    roots.approve(one).await;
    roots.settled().await;
    let apply = roots.tofu().hold("apply");
    roots.apply(&roots.set(one)).await;
    apply.reached.await.unwrap();
    let two = roots.open(NETWORK_APP).await;
    roots.approve(two).await;
    roots.passed().await;
    let status = roots.status(two).await;
    let network = status["roots"].as_array().unwrap().iter();
    let network = network.clone().find(|r| r["root"] == "network").unwrap();
    assert_eq!(network["state"], "waiting_for_holder", "{status:#}");
    let reply = roots.reply(two).await;
    assert!(reply.contains(&roots.record(one).basis), "{reply}");
    let runs = roots.executions("root-run").len();
    roots.hold(two, "pending").await;
    apply.release.send(()).unwrap();
    (one, two, runs)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_waiting_pr_is_planned_once_the_holder_is_merged() {
    let roots = Roots::flowing().await;
    let (one, two, runs) = advanced(&roots).await;
    // the pass that advanced #1 waits for GitHub, its replies written
    roots.stand.clock.until_sleeping_for(LAG).await;
    assert!(roots.record(one).approved.unwrap().merged);
    let merge = roots.main().await;
    assert!(roots.reply(one).await.contains(&merge));
    assert_eq!(roots.record(two).base_sha, merge);
    roots.stand.clock.advance(LAG);
    roots.stand.clock.until_sleeping_for(LAG).await;
    assert_eq!(roots.executions("root-run").len(), runs);
    roots.hold(two, "none").await;
    roots.stand.clock.advance(LAG);
    roots.settled().await;
    assert_eq!(roots.executions("root-run").len(), runs + 1);
    let both = ["network: planned", "app: waiting_for_upstream"];
    assert_eq!(roots.states(two).await, both);
    assert!(roots.reply(two).await.contains(&roots.set(two)));
}

/// A mergeability GitHub never computes is asked for a minute, then left to
/// the tick.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_waiting_for_a_mergeability_is_bounded() {
    let roots = Roots::flowing().await;
    let (_, two, runs) = advanced(&roots).await;
    for _ in 0..LAGS.as_secs() / LAG.as_secs() {
        roots.stand.clock.until_sleeping_for(LAG).await;
        roots.stand.clock.advance(LAG);
    }
    roots.settled().await;
    roots.hold(two, "none").await;
    assert_eq!(roots.executions("root-run").len(), runs);
    roots.tick().await;
    roots.settled().await;
    assert_eq!(roots.executions("root-run").len(), runs + 1);
}
