//! The daily drift plan (docs/root-drift.md#the-daily-drift-plan): claimed
//! once a UTC day on the clock the test moves, or by the operator's
//! command; what it finds listed in the drift issue, its outputs read
//! behind the access tokens.

use std::{sync::Arc, time::Duration};

use axum::{body::Body, extract::Request};
use sandcastle_core::{
    roots::{DriftState, drift_read, drift_run_read},
    store::Store as _,
};

use crate::common::{
    root_plans::{DriftStart, FakePlans},
    roots_world::{PLATFORM, RootsWorld},
};

use super::*;

use applying::{AGENT, apply_start, run_apply};
use drift::{issue, issue_writes};
use holding::{NET, close, hold, passes, plan_pr, pr};
use planning::APPROVER;

const DAY: Duration = Duration::from_hours(24);

/// The demo account outside `allow` and no approver.
const OUTSIDER: usize = 1;

/// The starts of drift runs so far.
fn drifts(w: &RootsWorld) -> Vec<DriftStart> {
    w.h.executor.drifts.lock().unwrap().clone()
}

/// Runs the last drift run started, no pass after it.
async fn run_last(w: &RootsWorld, plans: &Arc<FakePlans>) -> DriftStart {
    let start = drifts(w).last().unwrap().clone();
    let run = w.f.drift_run(&w.h, &start, plans);
    assert!(run.run(&start.run).await.unwrap());
    start
}

/// Runs the last drift run started, then the pass that records it.
async fn ran(w: &RootsWorld, plans: &Arc<FakePlans>) -> DriftStart {
    let start = run_last(w, plans).await;
    w.pass().await;
    start
}

/// An operator's drift plan, run and not recorded yet.
async fn plan_now(w: &RootsWorld, plans: &Arc<FakePlans>) -> DriftStart {
    let (code, now) = rest(w, "POST", Some(AGENT), "").await;
    assert_eq!((code, &now["running"]), (200, &json!(false)), "{now}");
    run_last(w, plans).await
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
/// then opens for an account of `allow`.
async fn links(w: &RootsWorld, run: &DriftStart) -> bool {
    let path = format!("/{}/network", run.run);
    let (_, body) = issue(w).await.unwrap();
    let linked = body.contains(&format!("/v1/drift-plans{path})"));
    let (code, _) = rest(w, "GET", Some(AGENT), &path).await;
    assert_eq!(code, if linked { 200 } else { 404 }, "{body}");
    linked
}

/// `method /v1/drift-plans{path}` as the demo account `user`, or with no
/// token.
async fn rest(w: &RootsWorld, method: &str, user: Option<usize>, path: &str) -> (u16, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("/v1/drift-plans{path}"));
    if let Some(user) = user {
        request = request.header("authorization", format!("Bearer {}", w.token(user)));
    }
    let request = request.body(Body::empty()).unwrap();
    let (status, body) = send(w.f.router.clone(), request).await;
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn once_a_day() {
    let w = RootsWorld::new(&[], false).await;
    let plans = FakePlans::new();
    passes(&w, 3).await;
    assert_eq!(drifts(&w).len(), 1, "claimed by the first pass alone");
    ran(&w, &plans).await;
    passes(&w, 2).await;
    assert_eq!(drifts(&w).len(), 1);
    w.h.clock.advance(DAY);
    passes(&w, 2).await;
    assert_eq!(drifts(&w).len(), 2);
    // a run found dead is ended, and no other starts that day
    w.h.executor.kill(&drifts(&w)[1].id);
    passes(&w, 3).await;
    assert_eq!(drifts(&w).len(), 2);
    let (_, drift) = drift_read(&*w.h.store, PLATFORM).unwrap();
    assert!(drift.plans.values().all(|f| f.state == DriftState::Failed));
}

#[tokio::test]
async fn a_drifted_root_is_listed() {
    // edge lives in another repository than the other roots
    let w = RootsWorld::new(&[], false).await;
    let plans = FakePlans::new();
    plans.drifted.lock().unwrap().push("roots/network".into());
    w.pass().await;
    let start = ran(&w, &plans).await;
    let tokens: Vec<&String> = start.tokens.keys().collect();
    assert_eq!(tokens, ["demo-second/hello", PLATFORM]);
    assert_ne!(start.tokens["demo-second/hello"], start.tokens[PLATFORM]);
    let (_, run) = drift_run_read(&*w.h.store).unwrap();
    let run = run.unwrap();
    let main = w.main().await;
    assert_eq!(run.repos[1].commit, Ok(main.clone()));
    assert_ne!(run.repos[0].commit, Ok(main.clone()));
    // each planned in its own repository's tree
    let planned = plans.drifts.lock().unwrap().clone();
    assert_eq!(planned.len(), 4);
    let edge = planned
        .iter()
        .find(|p| p.request.dir.ends_with("roots/edge"));
    assert_eq!(edge.unwrap().files["main.tf"], "# edge\n");
    let (_, body) = issue(&w).await.expect("a drift issue");
    let link = format!("/v1/drift-plans/{}/network)", start.run);
    for part in ["`network`: **drifted**", &main, &run.day, &link] {
        assert!(body.contains(part), "{part}: {body}");
    }
    // nothing of the other repository's clear root is reported there
    assert!(!body.contains("`edge`"), "{body}");
    let (_, other) = drift_read(&*w.h.store, "demo-second/hello").unwrap();
    assert_eq!(other.plans["edge"].state, DriftState::Clear);
    assert_eq!(other.issue, None, "nothing to report");
}

#[tokio::test]
async fn clear_and_failed_roots_are_listed() {
    let w = RootsWorld::new(&[], false).await;
    let plans = FakePlans::new();
    plans.drifted.lock().unwrap().push("roots/network".into());
    plans.fails.lock().unwrap().push("roots/dns".into());
    w.pass().await;
    let start = ran(&w, &plans).await;
    let (_, body) = issue(&w).await.unwrap();
    let link = format!("/v1/drift-plans/{}/dns)", start.run);
    assert!(body.contains("`dns`: **plan failed**"), "{body}");
    assert!(body.contains(&link), "{body}");
    let (code, output) = rest(&w, "GET", Some(AGENT), &format!("/{}/dns", start.run)).await;
    assert_eq!(code, 200, "{output}");
    assert!(
        output["output"]
            .as_str()
            .unwrap()
            .contains("no credentials")
    );
    plans.drifted.lock().unwrap().clear();
    w.h.clock.advance(DAY);
    w.pass().await;
    ran(&w, &plans).await;
    let (_, body) = issue(&w).await.unwrap();
    assert!(body.contains("`network`: clear since"), "{body}");
    assert!(body.contains("`dns`: **plan failed**"), "{body}");
}

#[tokio::test]
async fn a_held_root_is_skipped() {
    let mut w = RootsWorld::new(&[NET], false).await;
    let plans = FakePlans::new();
    // the day's run before any root is held
    w.pass().await;
    ran(&w, &plans).await;
    let (n, set) = plan_pr(&mut w, NET.name, &plans).await;
    hold(&mut w, n, &set).await;
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    close(&w, n).await;
    w.h.clock.advance(DAY);
    w.pass().await;
    let before = plans.drifts.lock().unwrap().len();
    ran(&w, &plans).await;
    let planned = plans.drifts.lock().unwrap()[before..].to_vec();
    assert!(!planned.is_empty());
    assert!(
        planned
            .iter()
            .all(|p| !p.request.dir.ends_with("roots/network"))
    );
    let (_, body) = issue(&w).await.unwrap();
    let line = format!("{} holds it", pr(n));
    assert!(body.contains("`network`: not planned"), "{body}");
    assert!(body.contains(&line), "{body}");
}

#[tokio::test]
async fn the_drift_plan_changes_nothing() {
    let w = RootsWorld::new(&[], false).await;
    let plans = FakePlans::new();
    plans.drifted.lock().unwrap().push("roots/network".into());
    w.pass().await;
    ran(&w, &plans).await;
    let body = issue(&w).await.unwrap();
    let writes = issue_writes(&w);
    for prefix in [
        "plan-sets/",
        "plans/",
        "locks/",
        "root-locks/",
        "root-runs/",
    ] {
        assert_eq!(w.h.store.list(prefix).unwrap(), Vec::<String>::new());
    }
    assert!(plans.applies().is_empty() && plans.planned().is_empty());
    // the next day finds the same: no edit, no pin, its outputs not kept
    w.h.clock.advance(DAY);
    w.pass().await;
    let start = ran(&w, &plans).await;
    passes(&w, 2).await;
    assert_eq!(issue(&w).await.unwrap(), body);
    assert_eq!(issue_writes(&w), writes);
    w.h.clock.advance(DAY);
    w.pass().await;
    ran(&w, &plans).await;
    let kept =
        w.h.store
            .list(&format!("drift-plans/{}/", start.run))
            .unwrap();
    assert_eq!(kept, Vec::<String>::new(), "nothing links that run");
}

#[tokio::test]
async fn the_command_plans_again_now() {
    let w = RootsWorld::new(&[], false).await;
    let plans = FakePlans::new();
    w.pass().await;
    // one runs: the command answers it
    let (code, running) = rest(&w, "POST", Some(APPROVER), "").await;
    assert_eq!(
        (code, &running["running"]),
        (200, &json!(true)),
        "{running}"
    );
    let first = ran(&w, &plans).await;
    assert_eq!(running["run"], json!(first.run));
    assert_eq!(issue(&w).await, None, "every root is clear");
    plans.drifted.lock().unwrap().push("roots/network".into());
    let (code, now) = rest(&w, "POST", Some(AGENT), "").await;
    assert_eq!((code, &now["running"]), (200, &json!(false)), "{now}");
    assert_ne!(now["run"], json!(first.run));
    ran(&w, &plans).await;
    let (_, body) = issue(&w).await.unwrap();
    assert!(body.contains("`network`: **drifted**"), "{body}");
    let (code, refused) = rest(&w, "POST", Some(OUTSIDER), "").await;
    assert_eq!(code, 401, "{refused}");
}

#[tokio::test]
async fn the_output_link_checks_allow() {
    let w = RootsWorld::new(&[], false).await;
    let plans = FakePlans::new();
    plans.drifted.lock().unwrap().push("roots/network".into());
    w.pass().await;
    let start = ran(&w, &plans).await;
    let path = format!("/{}/network", start.run);
    let (code, output) = rest(&w, "GET", Some(AGENT), &path).await;
    assert_eq!(code, 200, "{output}");
    assert_eq!(output["state"], json!("drifted"));
    assert!(output["output"].as_str().unwrap().contains("1 to change"));
    for user in [Some(OUTSIDER), None] {
        let (code, refused) = rest(&w, "GET", user, &path).await;
        assert_eq!(code, 401, "{refused}");
    }
    let (_, body) = issue(&w).await.unwrap();
    assert!(!body.contains("/logs/"), "no capability link: {body}");
    let (code, missing) = rest(&w, "GET", Some(AGENT), "/2000-01-01.9/network").await;
    assert_eq!((code, &missing["code"]), (404, &json!("not_found")));
}

/// The issue links the last drift's output until GitHub shows the body that
/// no longer does: it opens all that while, and goes after.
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
    w.h.clock.advance(DAY);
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
    assert_eq!(rest(&w, "GET", Some(AGENT), &path).await.0, 404);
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
    unanswered_pass(&w, "PATCH", &format!("/{number}")).await;
    assert!(links(&w, &second).await, "GitHub shows that edit still");
    w.pass().await;
    assert!(!links(&w, &second).await);
}

#[tokio::test]
async fn no_drift_on_google_cloud() {
    let w = RootsWorld::new(&[], true).await;
    passes(&w, 2).await;
    w.h.clock.advance(DAY);
    passes(&w, 2).await;
    assert!(drifts(&w).is_empty());
    assert_eq!(w.h.store.list("root-drift/").unwrap(), Vec::<String>::new());
    assert_eq!(issue(&w).await, None);
    let (code, refused) = rest(&w, "POST", Some(APPROVER), "").await;
    assert_eq!((code, &refused["code"]), (501, &json!("roots_unsupported")));
}
