//! The writes of the drift issue whose answer was lost
//! (docs/root-drift.md#the-drift-issue): landed, landing late or never, each
//! is settled whatever the drift plans found meanwhile, and an output opens
//! as long as GitHub shows its link.

use std::{sync::Arc, time::Duration};

use axum::http::StatusCode;
use sandcastle_core::{
    replies::POST_GRACE,
    roots::{Drift, DriftState, KEPT, drift_read},
};

use crate::common::{
    root_plans::{DriftStart, FakePlans},
    roots_world::{PLATFORM, RootsWorld},
};

use super::*;

use applying::AGENT;
use drift::{issue, issue_writes};
use drift_plan::{DAY, plan_now, ran, rest, run_last};

/// A world whose root `network` drifted, its run ended and not recorded yet.
async fn drifted() -> (RootsWorld, Arc<FakePlans>, DriftStart) {
    let w = RootsWorld::new(&[], false).await;
    let plans = FakePlans::new();
    plans.drifted.lock().unwrap().push("roots/network".into());
    w.pass().await;
    let run = run_last(&w, &plans).await;
    (w, plans, run)
}

fn recorded(w: &RootsWorld) -> Drift {
    drift_read(&*w.h.store, PLATFORM).unwrap().1
}

/// The next request `method` of [`PLATFORM`]'s `issues{rest}` is answered
/// `status` by a gateway, not by GitHub.
fn gateway(w: &RootsWorld, method: &str, rest: &str, status: StatusCode) {
    let path = format!("/repos/{PLATFORM}/issues{rest}");
    w.gate.answer(method, &path, status);
}

/// A pass whose request `method` of [`PLATFORM`]'s `issues{rest}` never
/// reaches GitHub, which does not answer it in time.
async fn unanswered_pass(w: &RootsWorld, method: &str, rest: &str) {
    let path = format!("/repos/{PLATFORM}/issues{rest}");
    w.gate.arm(method, &path);
    let ops = w.f.ops.clone();
    let pass = tokio::spawn(async move { sandcastle_server::reconcile(&ops).await });
    w.gate.reached.notified().await;
    w.h.clock.advance(Duration::from_mins(5));
    pass.await.unwrap();
}

/// Loses GitHub's answer to the next write of an issue, which lands.
async fn lose_answer(w: &RootsWorld) {
    let (code, _) = w.post(0, "/_stand/issues/drop-next", &json!({})).await;
    assert_eq!(code, 200);
}

/// Whether the drift issue links the output of `network` in `run`, which
/// opens for an account of `allow` then, and for [`KEPT`] after.
async fn links(w: &RootsWorld, run: &DriftStart) -> bool {
    let path = format!("/{}/network", run.run);
    let (_, body) = issue(w).await.unwrap();
    let linked = body.contains(&format!("/v1/drift-plans{path})"));
    let (code, _) = rest(w, "GET", Some(AGENT), &path).await;
    assert_eq!(code, 200, "{body}");
    linked
}

/// The issue links the last drift's output until GitHub shows the body that
/// no longer does: it opens all that while, and goes [`KEPT`] after GitHub
/// answered that edit, though its run is older than that by then.
#[tokio::test]
async fn an_output_stays_while_the_issue_links_it() {
    let w = RootsWorld::new(&[], false).await;
    let plans = FakePlans::new();
    plans.drifted.lock().unwrap().push("roots/network".into());
    w.pass().await;
    let first = ran(&w, &plans).await;
    let (number, _) = issue(&w).await.unwrap();
    let path = format!("/{}/network", first.run);
    plans.drifted.lock().unwrap().clear();
    w.h.clock.advance(KEPT + DAY);
    w.pass().await;
    run_last(&w, &plans).await;
    w.gate
        .arm("PATCH", &format!("/repos/{PLATFORM}/issues/{number}"));
    let ops = w.f.ops.clone();
    let pass = tokio::spawn(async move { sandcastle_server::reconcile(&ops).await });
    w.gate.reached.notified().await;
    // recorded clear, its edit under way: another pass removes nothing
    let (_, drift) = drift_read(&*w.h.store, PLATFORM).unwrap();
    assert_eq!(drift.plans["network"].state, DriftState::Clear);
    w.pass().await;
    let (_, body) = issue(&w).await.unwrap();
    assert!(body.contains(&format!("/v1/drift-plans{path})")), "{body}");
    assert_eq!(rest(&w, "GET", Some(AGENT), &path).await.0, 200);
    // the edit is not answered in time: nor does its own pass
    w.h.clock.advance(Duration::from_mins(5));
    pass.await.unwrap();
    assert!(issue(&w).await.unwrap().1.contains(&path));
    assert_eq!(rest(&w, "GET", Some(AGENT), &path).await.0, 200);
    w.pass().await;
    let (_, body) = issue(&w).await.unwrap();
    assert!(!body.contains(&path), "{body}");
    w.h.clock
        .advance(KEPT.checked_sub(Duration::from_secs(1)).unwrap());
    w.pass().await;
    let (code, output) = rest(&w, "GET", Some(AGENT), &path).await;
    assert_eq!((code, &output["run"]), (200, &json!(first.run)));
    w.h.clock.advance(Duration::from_secs(1));
    w.pass().await;
    assert_eq!(rest(&w, "GET", Some(AGENT), &path).await.0, 404);
    assert!(recorded(&w).unlinked.is_empty());
}

/// The answer to the issue's creation is lost and the drift is gone by the
/// next publication: the same issue is found, pinned and marked clear, its
/// old link open as long as GitHub shows it.
#[tokio::test]
async fn an_issue_of_a_lost_answer_is_found_once_clear() {
    let w = RootsWorld::new(&[], false).await;
    let plans = FakePlans::new();
    plans.drifted.lock().unwrap().push("roots/network".into());
    w.pass().await;
    lose_answer(&w).await;
    let first = ran(&w, &plans).await;
    let (number, _) = issue(&w).await.expect("opened");
    let (_, drift) = drift_read(&*w.h.store, PLATFORM).unwrap();
    assert_eq!(drift.issue, None, "its answer lost");
    assert!(links(&w, &first).await);

    plans.drifted.lock().unwrap().clear();
    plan_now(&w, &plans).await;
    unanswered_pass(&w, "PATCH", &format!("/{number}")).await;
    let (_, drift) = drift_read(&*w.h.store, PLATFORM).unwrap();
    assert_eq!(drift.plans["network"].state, DriftState::Clear);
    assert!(links(&w, &first).await, "GitHub shows the first body still");

    w.pass().await;
    let (same, body) = issue(&w).await.unwrap();
    assert_eq!(same, number);
    assert!(body.contains("`network`: clear since"), "{body}");
    assert!(!links(&w, &first).await);
    let (_, drift) = drift_read(&*w.h.store, PLATFORM).unwrap();
    assert_eq!((drift.issue, drift.pinned), (Some(number), true));
}

/// A creation that never landed leaves nothing to find once the drift is
/// gone: no issue is opened, and the search ends.
#[tokio::test]
async fn an_issue_never_opened_is_not_opened_once_clear() {
    let w = RootsWorld::new(&[], false).await;
    let plans = FakePlans::new();
    plans.drifted.lock().unwrap().push("roots/network".into());
    w.pass().await;
    run_last(&w, &plans).await;
    unanswered_pass(&w, "POST", "").await;
    plans.drifted.lock().unwrap().clear();
    plan_now(&w, &plans).await;
    w.pass().await;
    assert_eq!(issue(&w).await, None);
    let (_, drift) = drift_read(&*w.h.store, PLATFORM).unwrap();
    assert_eq!((drift.issue, drift.bodies), (None, Vec::new()));
}

/// The answer to an edit is lost, the edit landed: its links open too until
/// a later body is shown.
#[tokio::test]
async fn an_edit_of_a_lost_answer_keeps_its_output() {
    let w = RootsWorld::new(&[], false).await;
    let plans = FakePlans::new();
    plans.drifted.lock().unwrap().push("roots/network".into());
    w.pass().await;
    ran(&w, &plans).await;
    let (number, _) = issue(&w).await.unwrap();
    plans.fails.lock().unwrap().push("roots/network".into());
    let second = plan_now(&w, &plans).await;
    lose_answer(&w).await;
    w.pass().await;
    assert!(links(&w, &second).await, "the edit landed");
    plans.fails.lock().unwrap().clear();
    plans.drifted.lock().unwrap().clear();
    plan_now(&w, &plans).await;
    w.h.clock.advance(POST_GRACE);
    unanswered_pass(&w, "PATCH", &format!("/{number}")).await;
    assert!(links(&w, &second).await, "GitHub shows that edit still");
    w.pass().await;
    assert!(!links(&w, &second).await);
}

/// A gateway's 504 to the issue's creation, which reaches GitHub only after
/// a drift plan found every root clear and a pass found no issue: the same
/// issue is adopted, marked clear and pinned, its old link open until then.
#[tokio::test]
async fn an_issue_created_late_is_adopted_once_clear() {
    let (w, plans, first) = drifted().await;
    gateway(&w, "POST", "", StatusCode::GATEWAY_TIMEOUT);
    w.pass().await;
    plans.drifted.lock().unwrap().clear();
    plan_now(&w, &plans).await;
    w.pass().await;
    assert_eq!(issue(&w).await, None);
    let drift = recorded(&w);
    assert_eq!(drift.plans["network"].state, DriftState::Clear);

    w.land().await;
    let (number, _) = issue(&w).await.expect("landed late");
    assert!(links(&w, &first).await);
    w.pass().await;
    let (same, body) = issue(&w).await.unwrap();
    assert_eq!(same, number);
    assert!(body.contains("`network`: clear since"), "{body}");
    assert!(!links(&w, &first).await);
    let drift = recorded(&w);
    assert_eq!((drift.issue, drift.pinned), (Some(number), true));
}

/// While a creation may still land no other is sent, the drift still there;
/// one GitHub refused is sent again by the next pass.
#[tokio::test]
async fn a_creation_is_sent_again_only_after_the_grace() {
    let (w, _, run) = drifted().await;
    gateway(&w, "POST", "", StatusCode::SERVICE_UNAVAILABLE);
    w.pass().await;
    assert_eq!(issue_writes(&w), 1, "refused");
    gateway(&w, "POST", "", StatusCode::GATEWAY_TIMEOUT);
    w.pass().await;
    assert_eq!(issue_writes(&w), 2, "sent again at once");
    w.h.advance(POST_GRACE.as_secs() - 1);
    w.pass().await;
    assert_eq!(issue_writes(&w), 2, "no second POST in the grace");
    assert_eq!(issue(&w).await, None);
    w.h.advance(1);
    w.pass().await;
    assert!(links(&w, &run).await);
    assert!(recorded(&w).pinned);
}

/// A gateway's 504 to an edit that reaches GitHub late: no later edit is
/// sent that it would undo, and its link opens until one is.
#[tokio::test]
async fn a_late_edit_undoes_no_later_one() {
    let (w, plans, _) = drifted().await;
    w.pass().await;
    let (number, _) = issue(&w).await.unwrap();
    plans.fails.lock().unwrap().push("roots/network".into());
    let second = plan_now(&w, &plans).await;
    let path = format!("/{number}");
    gateway(&w, "PATCH", &path, StatusCode::GATEWAY_TIMEOUT);
    w.pass().await;
    plans.fails.lock().unwrap().clear();
    plans.drifted.lock().unwrap().clear();
    plan_now(&w, &plans).await;
    let writes = issue_writes(&w);
    w.pass().await;
    assert_eq!(issue_writes(&w), writes, "no other edit in the grace");
    w.land().await;
    assert!(links(&w, &second).await);
    w.h.clock.advance(POST_GRACE);
    w.pass().await;
    let (_, body) = issue(&w).await.unwrap();
    assert!(body.contains("`network`: clear since"), "{body}");
    assert!(!links(&w, &second).await);
}
