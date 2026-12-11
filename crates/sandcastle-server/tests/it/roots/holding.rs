//! What the scenarios of roots' holds share: a PR planned besides others,
//! its set's apply admitted (the hold taken) and the holds as the Store
//! keeps them.

use std::sync::Arc;

use sandcastle_core::roots::{RootLocks, locks_read};
use serde_json::{Value, json};

use crate::common::{
    root_plans::FakePlans,
    roots_world::{Branch, PLATFORM, RootsWorld},
};

use super::applying::{apply_by_comment, offered};
use super::planning::{APPROVER, approve, published, run, starts};

/// A branch changing `network` alone, by a file the other branches leave
/// (so that one merges onto the other without a conflict).
pub const NET: Branch = Branch {
    name: "change-network",
    base: "main",
    files: &[("roots/network/peering.tf", "# network, another change\n")],
};

/// A branch changing `dns`, `network` and `app`, which follows `network`.
pub const ALL: Branch = Branch {
    name: "change-all",
    base: "main",
    files: &[
        ("roots/dns/main.tf", "# dns, changed\n"),
        ("roots/network/main.tf", "# network, changed\n"),
        ("roots/app/main.tf", "# app, changed\n"),
    ],
};

/// `owner/repo#n` of [`PLATFORM`].
pub fn pr(n: u64) -> String {
    format!("{PLATFORM}#{n}")
}

/// Opens a PR from `branch`, approves it, runs the root run a pass starts
/// and publishes its set: the PR's number and the last set its reply
/// offers.
pub async fn plan_pr(w: &mut RootsWorld, branch: &str, plans: &Arc<FakePlans>) -> (u64, String) {
    let n = w.open(branch).await;
    approve(w, n).await;
    w.pass().await;
    let start = starts(w).last().unwrap().clone();
    run(w, &start, plans).await.expect("its plan set");
    let body = published(w, n).await;
    (n, offered(&body).last().expect(&body).clone())
}

/// Runs the last root run started and publishes PR `n`'s reply: the last
/// set it offers.
pub async fn plan_next(w: &RootsWorld, n: u64, plans: &Arc<FakePlans>) -> String {
    let start = starts(w).last().unwrap().clone();
    run(w, &start, plans).await.expect("its plan set");
    let body = published(w, n).await;
    offered(&body).last().expect(&body).clone()
}

/// The names of the roots the last root run started plans.
pub fn last_plan(w: &RootsWorld) -> Vec<String> {
    let start = starts(w).last().unwrap().clone();
    let run = sandcastle_core::roots::run_read(&*w.h.store, &start.run);
    let run = run.unwrap().unwrap().1;
    run.plan.into_iter().map(|r| r.name).collect()
}

/// Applies `set` of PR `n` by comment, which takes its holds, and lets a
/// pass start its apply run (not run).
pub async fn hold(w: &mut RootsWorld, n: u64, set: &str) {
    let answer = apply_by_comment(w, APPROVER, n, set).await;
    assert!(answer.contains(set) && !answer.contains("(`"), "{answer}");
    w.pass().await;
}

/// The holds of [`PLATFORM`]'s roots.
pub fn locks(w: &RootsWorld) -> RootLocks {
    locks_read(&*w.h.store, PLATFORM).unwrap().1
}

/// The PR holding `root`, if any.
pub fn holder(w: &RootsWorld, root: &str) -> Option<String> {
    locks(w).hold(root).map(|h| h.pr.clone())
}

/// The root `root` of the roots' status `status`.
pub fn root_of<'a>(status: &'a Value, root: &str) -> &'a Value {
    let roots = status["roots"].as_array().unwrap();
    roots.iter().find(|r| r["root"] == root).expect(root)
}

/// Whether the reply `body` says `root` waits for PR `n` (`why`: `which
/// holds it`, or a root it follows).
pub fn waits_for(body: &str, root: &str, n: u64, holds_it: bool) -> bool {
    let why = if holds_it {
        "which holds it"
    } else {
        "which holds a root it follows"
    };
    body.contains(&format!("`{root}`: waits for {}, {why}", pr(n)))
}

/// Closes PR `n` without merging, as on GitHub.
pub async fn close(w: &RootsWorld, n: u64) {
    let path = format!("/_stand/repos/{PLATFORM}/issues/{n}/close");
    let (code, closed) = w.post(0, &path, &json!({})).await;
    assert_eq!(code, 200, "{closed}");
}

/// Moves [`PLATFORM`]'s `main` by someone else now (`files` of a new
/// commit, or `head_of` a PR).
pub async fn move_main(w: &RootsWorld, to: &Value) {
    let path = format!("/_stand/repos/{PLATFORM}/branches/main/push");
    let (code, moved) = w.post(0, &path, to).await;
    assert_eq!(code, 200, "{moved}");
}

/// Whether PR `n`'s reply asks an approver for an approval.
pub async fn asks_approval(w: &RootsWorld, n: u64) -> bool {
    (w.reply(n).await).contains("Waiting for an approver's approval")
}

/// Runs `passes` passes.
pub async fn passes(w: &RootsWorld, passes: usize) {
    for _ in 0..passes {
        w.pass().await;
    }
}
