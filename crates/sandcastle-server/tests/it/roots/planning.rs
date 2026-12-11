//! What the scenarios of root runs share: approving a PR's roots by
//! comment, the root run started by a pass, run on its own token with the
//! plans' double, and the PR's reply as the passes publish it.

use std::sync::Arc;

use axum::{body::Body, extract::Request};
use sandcastle_core::roots::PlanSet;

use crate::common::{
    root_plans::{FakePlans, RootStart},
    roots_world::{Branch, PLATFORM, RootsWorld},
    send,
};

/// The approver on the fake.
pub const APPROVER: usize = 2;

/// A branch changing the roots `network` and `dns`, which follow none.
pub const NET_DNS: Branch = Branch {
    name: "change-network-dns",
    base: "main",
    files: &[
        ("roots/network/main.tf", "# network, changed\n"),
        ("roots/dns/main.tf", "# dns, changed\n"),
    ],
};

/// A branch changing `network` and `app`, which follows it.
pub const NET_APP: Branch = Branch {
    name: "change-network-app",
    base: "main",
    files: &[
        ("roots/network/main.tf", "# network, changed\n"),
        ("roots/app/main.tf", "# app, changed\n"),
    ],
};

/// Approves PR `n`'s current id by comment: the id.
pub async fn approve(w: &mut RootsWorld, n: u64) -> String {
    let id = w.id(n);
    let answer = (w.comment(APPROVER, PLATFORM, n, &format!("sandcastle approve {id}"))).await;
    assert!(answer.contains(&id), "{answer}");
    id
}

/// The root runs started, in order.
pub fn starts(w: &RootsWorld) -> Vec<RootStart> {
    w.h.executor.roots.lock().unwrap().clone()
}

/// The approval the run of `start` plans.
pub fn approval_of(w: &RootsWorld, start: &RootStart) -> String {
    let run = sandcastle_core::roots::run_read(&*w.h.store, &start.run);
    run.unwrap().expect("its record").1.approval
}

/// The one root run started.
pub fn started(w: &RootsWorld) -> RootStart {
    let all = starts(w);
    let [one] = all.as_slice() else {
        panic!("{all:#?}")
    };
    one.clone()
}

/// Opens a PR from `branch`, approves it and runs a pass, which makes its
/// merge commit and starts its root run: the PR's number, the approval id
/// and the start.
pub async fn approved(w: &mut RootsWorld, branch: &str) -> (u64, String, RootStart) {
    let n = w.open(branch).await;
    let id = approve(w, n).await;
    w.pass().await;
    (n, id, started(w))
}

/// Runs the root run of `start` to its end on `plans`: its plan set's id.
pub async fn run(w: &RootsWorld, start: &RootStart, plans: &Arc<FakePlans>) -> Option<String> {
    let run = w.f.root_run(&w.h, start, PLATFORM, plans);
    run.run(&start.run).await.unwrap()
}

/// PR `n`'s reply once a pass published it.
pub async fn published(w: &RootsWorld, n: u64) -> String {
    w.pass().await;
    w.reply(n).await
}

/// PR `n`'s plan set, as its record holds it.
pub fn plan_set(w: &RootsWorld, n: u64) -> Option<PlanSet> {
    w.record(n).approved.and_then(|a| a.sets.into_iter().next())
}

/// The full output behind `link`, read from `serve` as a browser does.
pub async fn opened(w: &RootsWorld, link: &str) -> String {
    let path = link.strip_prefix(w.url.trim_end_matches('/')).expect(link);
    let request = Request::get(path).body(Body::empty()).unwrap();
    let (status, body) = send(w.f.router.clone(), request).await;
    assert_eq!(status, 200, "{link}: {body}");
    body
}
