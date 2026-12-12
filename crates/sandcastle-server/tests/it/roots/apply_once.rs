//! An apply admission starts one run even when passes overlap. A REST retry
//! or a recovered comment replays its own admission after a crash or a lost
//! write race, even after launch. A fresh command is refused. The run can take
//! its lease even if the launching pass records the start first.

use std::sync::Arc;

use sandcastle_core::roots::keys;

use axum::{body::Body, extract::Request};

use crate::common::{
    app::ops_on,
    root_plans::FakePlans,
    roots_world::{PLATFORM, RootsWorld},
};

use super::*;

use applying::{
    applies, apply_by_comment, apply_start, planned, rest_apply, rest_apply_keyed, run_apply, shows,
};
use planning::{APPROVER, NET_DNS, published};

/// Fail the next write to this set's admission, either before the
/// write or after the Store committed it.
fn fail_admission_write(w: &RootsWorld, set: &str, committed: bool) {
    let write = format!("put {}{set}", keys::ROOT_APPLIES);
    *w.h.store.watched.lock().unwrap() = Some(common::Watched {
        faults: [(write, committed)].into(),
        ..common::Watched::default()
    });
}

fn assert_fault_taken(w: &RootsWorld) {
    let watch = w.h.store.watched.lock().unwrap().take().unwrap();
    assert!(watch.faults.is_empty(), "{:?}", watch.faults);
}

/// The claim failed before the executor was called. Only a set with
/// no durable claim can still get its first launch.
#[tokio::test]
async fn a_lost_apply_claim_answer_does_not_wait_for_the_launcher_to_die() {
    for committed in [false, true] {
        let mut w = RootsWorld::new(&[NET_DNS]).await;
        let plans = FakePlans::new();
        let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
        assert_eq!(rest_apply(&w, APPROVER, &set).await.0, 200);
        fail_admission_write(&w, &set, committed);
        w.pass().await;
        assert_fault_taken(&w);
        assert!(applies(&w).is_empty());
        assert!(w.h.executor.lives(&w.f.ops.me));
        w.h.clock.advance(sandcastle_core::ops::LEASE_LIVENESS);
        holding::passes(&w, 2).await;
        if !committed {
            assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
            both_applied(&w, n, &plans).await;
            continue;
        }
        let body = w.reply(n).await;
        for root in ["dns", "network"] {
            assert!(shows(&body, root, "**apply interrupted**"), "{body}");
            assert_eq!(holding::holder(&w, root), Some(holding::pr(n)));
        }
        assert!(applies(&w).is_empty());
        assert!(plans.applies().is_empty());
        let (code, released) = unlock::rest_unlock(&w, APPROVER, "network", None).await;
        assert_eq!(code, 200, "{released}");
    }
}

/// A second pass must distinguish a stalled launcher from a lost claim.
/// After launch, the execution can still be found by key if its ID was
/// never recorded on the admission.
#[tokio::test]
async fn a_live_apply_launch_and_its_unrecorded_execution_are_left_alone() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    assert_eq!(rest_apply(&w, APPROVER, &set).await.0, 200);
    let (reached, release) = w.h.faults.hold("after-apply-claim");
    let mut launch = Box::pin(w.pass());
    tokio::select! {
        _ = reached => {}
        lines = &mut launch => panic!("missed the claim: {lines:?}"),
    }
    w.h.clock.advance(sandcastle_core::ops::LEASE_LIVENESS);
    let other = Arc::new(ops_on(&w.h, w.f.ops.settings.clone(), &w.f.github));
    assert_eq!(compete(&w, &other).await, 0);
    assert!(applies(&w).is_empty());
    assert!(shows(&w.reply(n).await, "dns", "applying"));

    fail_admission_write(&w, &set, false);
    release.send(()).unwrap();
    launch.await;
    assert_fault_taken(&w);
    let start = apply_start(&w, &set);
    assert_eq!(compete(&w, &other).await, 0);
    assert!(run_apply(&w, &start, &plans).await);
    both_applied(&w, n, &plans).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn apply_admitted_once_runs_once() {
    stopped_over_rest().await;
    raced_over_rest().await;
    stopped_by_comment().await;
    competing().await;
    lease_after_the_start_recorded().await;
}

/// Both roots of PR `n` read applied, both saved plans applied by the one
/// run started.
async fn both_applied(w: &RootsWorld, n: u64, plans: &FakePlans) {
    let body = published(w, n).await;
    assert!(
        shows(&body, "dns", "applied") && shows(&body, "network", "applied"),
        "{body}"
    );
    assert_eq!(applies(w).len(), 1);
    assert_eq!(plans.applies().len(), 2);
}

/// A pass of this process and one of another, at once: the lines of each
/// that started an apply run.
async fn compete(w: &RootsWorld, other: &Arc<sandcastle_core::ops::Ops>) -> usize {
    // boxed: two passes in one future are too large for the scenarios
    let (a, b) = tokio::join!(
        Box::pin(w.pass()),
        Box::pin(sandcastle_server::reconcile(other))
    );
    (a.iter().chain(&b))
        .filter(|l| l.contains("started the apply run"))
        .count()
}

async fn stopped_over_rest() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    // stopped once its admission is written, its answer never sent
    let reached = w.h.faults.arm("after-apply-admission");
    tokio::select! {
        biased;
        _ = reached => {}
        answer = rest_apply_keyed(&w, APPROVER, &set, Some("apply-once")) => panic!("{answer:?}"),
    }
    // a pass claims and starts its run
    let started = w.pass().await;
    assert!(
        started.iter().any(|l| l.contains("started the apply run")),
        "{started:#?}"
    );
    // the command retried answers its admission; a new one is refused
    let (status, again) = rest_apply_keyed(&w, APPROVER, &set, Some("apply-once")).await;
    assert_eq!(status, 200, "{again}");
    assert_eq!(
        (&again["id"], &again["basis"], &again["by"]),
        (
            &json!(set),
            &json!(format!("{PLATFORM}#{n}")),
            &json!("demo-approver")
        ),
    );
    assert_eq!(again["roots"].as_array().unwrap().len(), 2, "{again}");
    for key in [Some("apply-new"), None] {
        let (status, refused) = rest_apply_keyed(&w, APPROVER, &set, key).await;
        assert_eq!(
            (status, &refused["code"]),
            (409, &json!("plan_set_applied"))
        );
    }
    let other = w.f.ops.clone();
    assert_eq!(compete(&w, &other).await, 0);
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    both_applied(&w, n, &plans).await;
    let (status, again) = rest_apply_keyed(&w, APPROVER, &set, Some("apply-once")).await;
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["id"], json!(set));
}

async fn raced_over_rest() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    // the first request held right before its admission's write
    let held = hold_apply_write(
        &w,
        keys::ROOT_APPLIES,
        &set,
        "\"request\":\"api-apply-race\"",
    );
    let request = Request::post(format!("/v1/plan-sets/{set}/apply"))
        .header("authorization", format!("Bearer {}", w.token(APPROVER)))
        .header("idempotency-key", "apply-race")
        .body(Body::empty())
        .unwrap();
    let first = tokio::spawn(send(w.f.router.clone(), request));
    w.h.store.entered.notified().await;
    // its retry admits the set, and a pass claims and starts its run
    let (status, again) = rest_apply_keyed(&w, APPROVER, &set, Some("apply-race")).await;
    assert_eq!(status, 200, "{again}");
    let started = w.pass().await;
    assert!(
        started.iter().any(|l| l.contains("started the apply run")),
        "{started:#?}"
    );
    // the first loses its write and answers the same admission; a new
    // command is refused
    held.send(()).unwrap();
    let (status, body) = first.await.unwrap();
    assert_eq!(
        (status, serde_json::from_str::<Value>(&body).unwrap()),
        (200, again)
    );
    let (status, refused) = rest_apply_keyed(&w, APPROVER, &set, Some("apply-new")).await;
    assert_eq!(
        (status, &refused["code"]),
        (409, &json!("plan_set_applied"))
    );
    let other = w.f.ops.clone();
    assert_eq!(compete(&w, &other).await, 0);
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    both_applied(&w, n, &plans).await;
}

async fn stopped_by_comment() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    // `serve` stopped once the comment's admission is written, its reply
    // never written
    let reached = w.h.faults.arm("after-apply-admission");
    let line = format!("sandcastle apply {set}");
    let path = format!("/repos/{PLATFORM}/issues/{n}/comments");
    let (status, posted) = w.post(APPROVER, &path, &json!({ "body": line })).await;
    assert_eq!(status.as_u16(), 201, "{posted}");
    reached.await.unwrap();
    w.h.executor.kill(&w.f.ops.me);
    // the next process's pass recovers the reply from the admission and
    // starts the run; a pass competing starts none
    let settings = w.f.ops.settings.clone();
    let next = ops_on(&w.h, settings, &w.f.github).with_approvers(vec!["demo-approver".into()]);
    let next = Arc::new(next);
    sandcastle_server::reconcile(&next).await;
    let answer = command_reply(&w, n, &line).await;
    assert!(
        answer.contains(&set) && !answer.contains("(`") && !answer.contains("may not have run"),
        "{answer}"
    );
    assert_eq!(applies(&w).len(), 1);
    assert_eq!(compete(&w, &next).await, 0);
    // a new command is refused
    let refused = apply_by_comment(&mut w, APPROVER, n, &set).await;
    assert!(refused.contains("(`plan_set_applied`)"), "{refused}");
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    both_applied(&w, n, &plans).await;
}

/// The bot's reply to the comment `line` on PR `n`.
async fn command_reply(w: &RootsWorld, n: u64, line: &str) -> String {
    let quoted = format!("> {line}\n");
    let all = w.comments(PLATFORM, n).await;
    let reply = (all.iter())
        .filter_map(|c| c["body"].as_str())
        .find(|b| b.starts_with(&quoted));
    reply.unwrap_or_else(|| panic!("{all:#?}")).to_owned()
}

async fn competing() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    let (status, first) = rest_apply(&w, APPROVER, &set).await;
    assert_eq!(status, 200, "{first}");
    // not started yet: another command answers the same admission
    let (status, again) = rest_apply(&w, APPROVER, &set).await;
    assert_eq!((status, &again), (200, &first));
    let answer = apply_by_comment(&mut w, APPROVER, n, &set).await;
    assert!(answer.contains(&set) && !answer.contains("(`"), "{answer}");
    let other = w.f.ops.clone();
    assert_eq!(compete(&w, &other).await, 1);
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    both_applied(&w, n, &plans).await;
    for _ in 0..2 {
        w.pass().await;
    }
    assert_eq!(applies(&w).len(), 1);
    let answer = apply_by_comment(&mut w, APPROVER, n, &set).await;
    assert!(answer.contains("(`plan_set_applied`)"), "{answer}");
}

/// Holds the next write of `set`'s record under `records` whose JSON holds
/// `field`.
fn hold_apply_write(
    w: &RootsWorld,
    records: &str,
    set: &str,
    field: &'static str,
) -> std::sync::mpsc::Sender<()> {
    let key = format!("{records}{set}");
    w.h.store
        .hold(move |k, value| k == key && String::from_utf8_lossy(value).contains(field))
}

async fn lease_after_the_start_recorded() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    // the pass held at its write of the execution it started
    let recorded = hold_apply_write(&w, keys::ROOT_APPLIES, &set, "\"started\":\"apply-");
    let pass = {
        let ops = w.f.ops.clone();
        tokio::spawn(async move { sandcastle_server::reconcile(&ops).await })
    };
    w.h.store.entered.notified().await;
    // the run reads the record before that write, and writes its lease
    // after it
    let start = apply_start(&w, &set);
    let leased = hold_apply_write(&w, keys::APPLY_RUNS, &set, "\"execution\":\"apply-");
    let running = {
        let run = w.f.root_run(&w.h, &start, PLATFORM, &plans);
        let set = set.clone();
        tokio::spawn(async move { run.apply(&set).await.unwrap() })
    };
    w.h.store.entered.notified().await;
    recorded.send(()).unwrap();
    pass.await.unwrap();
    leased.send(()).unwrap();
    assert!(running.await.unwrap());
    both_applied(&w, n, &plans).await;
}
