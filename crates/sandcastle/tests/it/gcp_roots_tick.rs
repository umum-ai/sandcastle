//! The scheduled pass as the fallback of the roots' flow on Google Cloud:
//! with each launch of a pass lost the next tick goes on, passes that
//! overlap do each step once, and an idle one launches nothing.

use sandcastle_core::ops::{LAUNCH_ANSWER, PASSES};
use sandcastle_gcp::double::run::Pause;

use crate::gcp_world::{
    APPROVER, RECONCILE_JOB,
    roots::{NETWORK, PLATFORM, Roots},
};

/// The launch of the pass after each command and after each run's end lost:
/// nothing of it goes on, and each tick, two overlapping processes, takes
/// the next step, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_tick_goes_on_after_each_lost_pass_and_overlaps_once() {
    let roots = Roots::flowing().await;
    let passes = roots.passes().len();
    let n = roots.open(NETWORK).await;
    roots.lose_the_next_pass();
    roots.approve(n).await;
    roots.settled().await;
    assert_eq!(
        roots.executions("root-run"),
        [] as [sandcastle_gcp::double::run::Ran; 0]
    );
    roots.lose_the_next_pass();
    roots.two_ticks(Some("plan")).await;
    assert_eq!(roots.executions("root-run").len(), 1);
    assert_eq!(
        roots.record(n).approved.unwrap().sets,
        [] as [sandcastle_core::roots::PlanSet; 0]
    );
    roots.two_ticks(None).await;
    let set = roots.set(n);
    roots.lose_the_next_pass();
    roots.apply(&set).await;
    roots.settled().await;
    assert_eq!(
        roots.executions("root-apply"),
        [] as [sandcastle_gcp::double::run::Ran; 0]
    );
    roots.lose_the_next_pass();
    roots.two_ticks(Some("apply")).await;
    assert_eq!(roots.executions("root-apply").len(), 1);
    assert!(!roots.record(n).approved.unwrap().merged);
    roots.two_ticks(None).await;
    assert!(roots.record(n).approved.unwrap().merged);
    assert_eq!(roots.passes().len(), passes, "every launch was lost");
    assert_eq!(roots.executions("root-run").len(), 1);
    assert_eq!(roots.executions("root-apply").len(), 1);
    let made = roots.read("/_stand/git-commits").await;
    assert_eq!(made["created"].as_array().unwrap().len(), 1, "{made:#}");
    assert_eq!(roots.read("/_stand/update-refs").await["calls"], 1);
}

/// An interrupted apply's root unlocked, by the CLI, with its pass lost:
/// planned again by the tick.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_tick_goes_on_after_a_lost_unlock() {
    let roots = Roots::flowing().await;
    let n = roots.open(NETWORK).await;
    roots.approve(n).await;
    roots.settled().await;
    let apply = roots.tofu().hold("apply");
    roots.apply(&roots.set(n)).await;
    apply.reached.await.unwrap();
    roots.passed().await;
    let [ran] = roots.executions("root-apply").try_into().unwrap();
    roots.stand.cancel(&ran.name).await;
    roots.tick().await;
    assert_eq!(roots.states(n).await, ["network: apply_interrupted"]);
    let unlock = ["unlock-root", PLATFORM, "network"];
    roots.lose_the_next_pass();
    let [code, _, err] = roots.cli(&unlock).await;
    assert_eq!(code, "0", "{err}");
    roots.settled().await;
    assert_eq!(roots.executions("root-run").len(), 1);
    roots.tick().await;
    roots.settled().await;
    assert_eq!(roots.executions("root-run").len(), 2);
}

/// A launch Cloud Run never answers keeps the approver's answer for a
/// bounded time, and changes nothing of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_tick_is_left_a_launch_without_an_answer() {
    let roots = Roots::flowing().await;
    let n = roots.open(NETWORK).await;
    (roots.stand.google.run).pause_runs_of(RECONCILE_JOB, Pause::Before);
    let clock = roots.stand.clock.clone();
    let launching = async {
        roots.stand.google.run.paused().await;
        clock.until_sleeping_for(LAUNCH_ANSWER).await;
        clock.advance(LAUNCH_ANSWER);
    };
    let (id, ()) = tokio::join!(roots.approve(n), launching);
    let approved = roots.record(n).approved.unwrap();
    assert_eq!((approved.id, approved.merge), (id, None));
    roots.tick().await;
    roots.settled().await;
    assert_eq!(roots.states(n).await, ["network: planned"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_tick_with_nothing_due_launches_no_pass() {
    let roots = Roots::flowing().await;
    let passes = roots.passes().len();
    let lines = roots.tick().await;
    let [one] = lines.as_slice() else {
        panic!("one pass: {lines:#?}")
    };
    assert!(one.starts_with("nothing to do"), "{one}");
    assert_eq!(roots.passes().len(), passes);
}

/// An execution past its bound runs no other pass: it launches the one due.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_tick_hands_what_is_due_past_its_bound_to_another() {
    let roots = Roots::flowing().await;
    let passes = roots.passes().len();
    let (n, ops) = (roots.open(NETWORK).await, &roots.serve.ops);
    let began = ops.clock.now();
    roots.stand.clock.advance(PASSES);
    let id = roots.record(n).approval.unwrap();
    let login = "demo-approver";
    assert_eq!(roots.asked("GET", "/v1/config", APPROVER).await.0, 200);
    ops.approve(login, &id).await.unwrap();
    assert!(!ops.goes_on(began).await);
    roots.settled().await;
    assert_eq!(roots.passes().len(), passes + 2, "it, and the plan's end");
    assert_eq!(roots.states(n).await, ["network: planned"]);
    assert!(!ops.goes_on(ops.clock.now()).await, "told once");
}
