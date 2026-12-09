//! What the scenarios of applies share: a PR planned and its set's id read
//! from its reply, as a user reads it; an apply by comment and over REST;
//! the apply runs a pass started, run on their own token with the plans'
//! double.

use std::sync::Arc;

use axum::{body::Body, extract::Request};
use serde_json::Value;

use crate::common::{
    root_plans::{FakePlans, RootStart},
    roots_world::{PLATFORM, RootsWorld},
    send,
};

use super::planning::{APPROVER, approved, published, run};

/// The demo account of `allow` that is no approver.
pub const AGENT: usize = 0;

/// The ids of the plan sets the reply `body` offers to apply, in order.
pub fn offered(body: &str) -> Vec<String> {
    const OFFER: &str = "an approver applies them with `sandcastle apply ";
    (body.match_indices(OFFER))
        .map(|(i, _)| {
            body[i + OFFER.len()..]
                .split('`')
                .next()
                .unwrap()
                .to_owned()
        })
        .collect()
}

/// Opens a PR from `branch`, approves it, runs its first root run on
/// `plans` and publishes it: the PR's number and the set's id its reply
/// offers.
pub async fn planned(w: &mut RootsWorld, branch: &str, plans: &Arc<FakePlans>) -> (u64, String) {
    let (n, _, start) = approved(w, branch).await;
    run(w, &start, plans).await.expect("its plan set");
    let body = published(w, n).await;
    let [set] = offered(&body)
        .try_into()
        .unwrap_or_else(|o| panic!("{o:?}: {body}"));
    (n, set)
}

/// `sandcastle apply <set>` commented on PR `n` as `user`: the reply.
pub async fn apply_by_comment(w: &mut RootsWorld, user: usize, n: u64, set: &str) -> String {
    w.comment(user, PLATFORM, n, &format!("sandcastle apply {set}"))
        .await
}

/// `POST /v1/plan-sets/{set}/apply` as `user`: its status and JSON.
pub async fn rest_apply(w: &RootsWorld, user: usize, set: &str) -> (u16, Value) {
    rest_apply_keyed(w, user, set, None).await
}

/// [`rest_apply`] with the `Idempotency-Key` `key`, if any.
pub async fn rest_apply_keyed(
    w: &RootsWorld,
    user: usize,
    set: &str,
    key: Option<&str>,
) -> (u16, Value) {
    let request = Request::post(format!("/v1/plan-sets/{set}/apply"))
        .header("authorization", format!("Bearer {}", w.token(user)));
    let request = match key {
        Some(key) => request.header("idempotency-key", key),
        None => request,
    };
    let request = request.body(Body::empty()).unwrap();
    let (status, body) = send(w.f.router.clone(), request).await;
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

/// No apply run was started, nothing was applied and PR `n`'s reply is
/// `before`, over a pass.
pub async fn nothing_applied(w: &RootsWorld, n: u64, before: &str, plans: &FakePlans) {
    w.pass().await;
    assert!(applies(w).is_empty());
    assert!(plans.applies().is_empty());
    assert_eq!(w.reply(n).await, before);
}

/// The apply runs started, in order.
pub fn applies(w: &RootsWorld) -> Vec<RootStart> {
    w.h.executor.applies.lock().unwrap().clone()
}

/// The one apply run started of `set`.
pub fn apply_start(w: &RootsWorld, set: &str) -> RootStart {
    let all: Vec<RootStart> = applies(w).into_iter().filter(|s| s.run == set).collect();
    let [one] = all.as_slice() else {
        panic!("{all:#?}")
    };
    one.clone()
}

/// Runs the apply run of `start` on `plans`: whether it ended.
pub async fn run_apply(w: &RootsWorld, start: &RootStart, plans: &Arc<FakePlans>) -> bool {
    let run = w.f.root_run(&w.h, start, PLATFORM, plans);
    run.apply(&start.run).await.unwrap()
}

/// Applies `set` of PR `n` by comment, lets a pass start its run, runs it
/// on `plans` and publishes it: the PR's reply.
pub async fn applied(w: &mut RootsWorld, n: u64, set: &str, plans: &Arc<FakePlans>) -> String {
    let answer = apply_by_comment(w, APPROVER, n, set).await;
    assert!(answer.contains(set), "{answer}");
    w.pass().await;
    assert!(run_apply(w, &apply_start(w, set), plans).await);
    published(w, n).await
}

/// The link of `root`'s apply output in the reply `body`.
pub fn apply_link(body: &str, root: &str) -> String {
    let line = (body.lines())
        .find(|l| l.starts_with(&format!("`{root}` (")))
        .unwrap_or_else(|| panic!("{root}: {body}"));
    let (_, rest) = line.split_once("[apply output](").expect(line);
    rest.split(')').next().unwrap().to_owned()
}

/// Whether the reply `body` shows `root` in `state`.
pub fn shows(body: &str, root: &str, state: &str) -> bool {
    (body.lines())
        .any(|l| l.starts_with(&format!("`{root}` (")) && l.contains(&format!("): {state}")))
}
