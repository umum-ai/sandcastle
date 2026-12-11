//! The base advanced once every selected root is applied (PRD §14,
//! docs/roots.md): one `updateRefs` with the write token moves the base
//! fast-forward from the planned base to Sandcastle's merge commit, and the
//! PR reads merged; a lost answer or a pass stopped before recording it is
//! recorded merged by the next pass with no second write; a recorded merge
//! stays when the base advances after.

use std::sync::Arc;

use axum::{body::Body, extract::Request};

use crate::common::{
    root_plans::FakePlans,
    roots_world::{PLATFORM, RootsWorld},
};

use super::*;

use applying::{AGENT, apply_by_comment, apply_start, planned, run_apply};
use planning::{APPROVER, NET_APP};
use status::{states, status};

/// How many `updateRefs` the fake received.
pub async fn update_refs(w: &RootsWorld) -> u64 {
    let (code, calls) = w.f.read("/_stand/update-refs").await;
    assert_eq!(code, 200, "{calls}");
    calls["calls"].as_u64().unwrap()
}

/// Arms a move of [`PLATFORM`]'s `main` by someone else (`to`: `files` of a
/// new commit, or `head_of` a PR), made when the next `updateRefs` of it
/// arrives, before it is judged.
pub async fn arm_move(w: &RootsWorld, mut to: Value) {
    to["armed"] = true.into();
    let path = format!("/_stand/repos/{PLATFORM}/branches/main/push");
    let (code, armed) = w.post(0, &path, &to).await;
    assert_eq!(code, 200, "{armed}");
}

/// A PR of [`NET_APP`]: `network`'s set planned and applied, `app`'s set
/// planned, applied by comment and its run ended, the pass that publishes
/// it (and advances the base) not run yet. The PR, both sets and the base
/// the plans were made on.
pub async fn applied_both(
    w: &mut RootsWorld,
    plans: &Arc<FakePlans>,
) -> (u64, [String; 2], String) {
    let (n, first) = planned(w, NET_APP.name, plans).await;
    let base = w.main().await;
    let app = apply_both(w, n, &first, plans).await;
    (n, [first, app], base)
}

/// [`applied_both`] from `network`'s set `first` of PR `n`, planned and
/// published: `app`'s set.
pub async fn apply_both(w: &mut RootsWorld, n: u64, first: &str, plans: &Arc<FakePlans>) -> String {
    let base = w.main().await;
    apply_by_comment(w, APPROVER, n, first).await;
    let app = void_sets::app_after(w, n, first, plans).await;
    // network applied, app outstanding: the base stays
    assert_eq!((w.main().await, update_refs(w).await), (base.clone(), 0));
    apply_by_comment(w, APPROVER, n, &app).await;
    w.pass().await;
    assert!(run_apply(w, &apply_start(w, &app), plans).await);
    assert_eq!((w.main().await, update_refs(w).await), (base, 0));
    app
}

/// The approval paragraph of a roots reply: its line naming the approver,
/// outside every fenced block (a plan's output is not Sandcastle's prose).
pub fn approval_paragraph(body: &str) -> &str {
    let mut open = None;
    for line in body.lines() {
        let run = line.len() - line.trim_start_matches('`').len();
        match open {
            None if run >= 3 => open = Some(run),
            None if line.starts_with("Approved by ") => return line,
            Some(n) if run >= n && line.trim_start_matches('`').trim().is_empty() => open = None,
            _ => {}
        }
    }
    panic!("no approval paragraph: {body}")
}

/// What the approval paragraph says while the base's advance is not
/// recorded.
pub const NOT_MOVED: &str = "the base branch is not moved";

/// PR `n` is merged on Sandcastle's record, its base at the merge commit
/// on the fake, after `calls` `updateRefs`: the PR's page, its REST answer,
/// its reply and its status say so, its approval unchanged.
pub async fn merged(w: &RootsWorld, n: u64, id: &str, calls: u64) -> String {
    let merge = w.record(n).approved.unwrap().merge.unwrap();
    assert_eq!(w.main().await, merge);
    assert_eq!(update_refs(w).await, calls);
    let pull = w.pull(n).await;
    assert_eq!(
        (pull["merged"].as_bool(), pull["merge_commit_sha"].as_str()),
        (Some(true), Some(merge.as_str())),
        "{pull}"
    );
    let page = Request::get(format!("/{PLATFORM}/pull/{n}"))
        .body(Body::empty())
        .unwrap();
    let (code, page) = send(w.f.fake.clone(), page).await;
    assert_eq!(code, 200);
    assert!(page.contains(", merged</p>"), "{page}");
    let body = w.reply(n).await;
    assert!(
        body.contains(&format!(
            "Every selected root is applied, and the pull request is merged: the base branch `main` is at \
             the merge commit `{merge}`."
        )),
        "{body}"
    );
    assert!(!approval_paragraph(&body).contains(NOT_MOVED), "{body}");
    let (_, read) = status(w, APPROVER, n).await;
    let applied = [("network", "applied"), ("app", "applied")];
    let applied: Vec<(String, String)> = applied
        .iter()
        .map(|(a, b)| ((*a).into(), (*b).into()))
        .collect();
    assert_eq!(states(&read), applied, "{read}");
    assert_eq!(
        (read["merged"].as_bool(), read["merge_commit"].as_str()),
        (Some(true), Some(merge.as_str()))
    );
    assert_eq!((w.id(n).as_str(), w.record(n).unmerged.len()), (id, 0));
    merge
}

#[tokio::test]
async fn roots_base_advances_and_pr_reads_merged() {
    let mut w = RootsWorld::new(&[NET_APP]).await;
    let plans = FakePlans::new();
    let (n, _, _) = applied_both(&mut w, &plans).await;
    let id = w.id(n);
    let body = w.reply(n).await;
    assert!(approval_paragraph(&body).contains(NOT_MOVED), "{body}");
    w.pass().await;
    merged(&w, n, &id, 1).await;
    // with the write token, the one that made the merge commit
    let seen = w.seen.lock().unwrap().clone();
    let token = |method: &str, path: &str| {
        let one = seen.iter().find(|s| s.method == method && s.path == path);
        one.unwrap_or_else(|| panic!("{method} {path}: {seen:#?}"))
            .token
            .clone()
    };
    let commits = format!("/repos/{PLATFORM}/git/commits");
    assert_eq!(token("POST", "/graphql"), token("POST", &commits));
    w.pass().await;
    assert_eq!(update_refs(&w).await, 1);
}

#[tokio::test]
async fn roots_lost_merge_answer_is_recorded_merged() {
    let mut w = RootsWorld::new(&[NET_APP]).await;
    let plans = FakePlans::new();
    let (n, _, _) = applied_both(&mut w, &plans).await;
    let id = w.id(n);
    let (code, _) = w.post(0, "/_stand/update-refs/drop-next", &json!({})).await;
    assert_eq!(code, 200);
    w.pass().await;
    // moved, its answer lost: nothing recorded yet
    let merge = w.record(n).approved.unwrap().merge.unwrap();
    assert_eq!(w.main().await, merge);
    assert!(!w.record(n).approved.unwrap().merged);
    w.pass().await;
    merged(&w, n, &id, 1).await;
    assert_eq!(w.h.executor.applies.lock().unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roots_merge_unrecorded_is_recorded_merged() {
    let mut w = RootsWorld::new(&[NET_APP]).await;
    let plans = FakePlans::new();
    let (n, _, _) = applied_both(&mut w, &plans).await;
    let id = w.id(n);
    let reached = w.h.faults.arm("after-base-advance");
    let pass = {
        let ops = w.f.ops.clone();
        tokio::spawn(async move { sandcastle_server::reconcile(&ops).await })
    };
    reached.await.unwrap();
    pass.abort();
    // its claim's release written: one written inside the next pass would
    // leave the merge to the pass after it
    assert!(pass.await.unwrap_err().is_cancelled());
    assert!(!w.record(n).approved.unwrap().merged);
    w.pass().await;
    merged(&w, n, &id, 1).await;
    assert_eq!(w.h.executor.applies.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn roots_status_keeps_a_merge_after_the_base_advances() {
    let mut w = RootsWorld::new(&[NET_APP]).await;
    let plans = FakePlans::new();
    let (n, _, _) = applied_both(&mut w, &plans).await;
    let id = w.id(n);
    w.pass().await;
    let merge = w.record(n).approved.unwrap().merge.unwrap();
    let later = w.push("main", &[("README.md", "a later commit\n")]).await;
    w.pass().await;
    let (_, read) = status(&w, AGENT, n).await;
    assert_eq!(
        (read["merged"].as_bool(), read["merge_commit"].as_str()),
        (Some(true), Some(merge.as_str())),
        "{read}"
    );
    assert_eq!(read["github"], json!({"merged": true, "base_tip": later}));
    assert_eq!((w.id(n), update_refs(&w).await), (id, 1));
    assert!(w.reply(n).await.contains("the pull request is merged"));
}
