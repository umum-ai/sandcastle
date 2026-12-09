//! The base's moves that overlap Sandcastle's own (PRD §14,
//! docs/roots.md): passes that overlap submit one `updateRefs` at a time,
//! and a write refused as stale is judged by the tip it finds; a PR merged
//! on GitHub is planned on its base only while the base holds its head;
//! the base moved to the merge commit while a root is outstanding is a
//! moved base like any other.

use sandcastle_core::providers::{Advance, GitHub};

use crate::common::{
    app::ops_on,
    root_plans::FakePlans,
    roots_world::{Branch, PLATFORM, RootsWorld},
};

use super::*;

use applying::{applies, apply_by_comment, planned};
use merge_advance::{applied_both, merged, update_refs};
use planning::{APPROVER, NET_APP, approve, starts};

/// A branch changing `dns` alone, off `main`: its head is no descendant of
/// [`NET_APP`]'s.
const DNS: Branch = Branch {
    name: "change-dns",
    base: "main",
    files: &[("roots/dns/main.tf", "# dns, changed\n")],
};

/// Moves [`PLATFORM`]'s `main` by someone else now (`files` of a new
/// commit, or `head_of` a PR).
async fn move_main(w: &RootsWorld, to: &Value) {
    let path = format!("/_stand/repos/{PLATFORM}/branches/main/push");
    let (code, moved) = w.post(0, &path, to).await;
    assert_eq!(code, 200, "{moved}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roots_overlapping_passes_advance_the_base_once() {
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let plans = FakePlans::new();
    let (n, _, _) = applied_both(&mut w, &plans).await;
    let id = w.id(n);
    w.gate.arm("POST", "/graphql");
    let held = {
        let ops = w.f.ops.clone();
        tokio::spawn(async move { sandcastle_server::reconcile(&ops).await })
    };
    w.gate.reached.notified().await;
    // another pass of this process leaves the write to the one held
    w.pass().await;
    assert_eq!(update_refs(&w).await, 0);
    // a pass of another process, which finds this one dead, writes it,
    // its answer lost
    w.h.executor.alive.lock().unwrap().remove(&w.f.ops.me);
    let other = ops_on(&w.h, w.f.ops.settings.clone(), &w.f.github);
    let (code, _) = w.post(0, "/_stand/update-refs/drop-next", &json!({})).await;
    assert_eq!(code, 200);
    sandcastle_server::reconcile(&other).await;
    let merge = w.record(n).approved.unwrap().merge.unwrap();
    assert_eq!((update_refs(&w).await, w.main().await), (1, merge));
    // the held write, refused as stale, finds the base at the merge commit
    w.gate.release.notify_one();
    held.await.unwrap();
    w.pass().await;
    merged(&w, n, &id, 2).await;
    assert_eq!(applies(&w).len(), 2);
}

/// Approves PR `n`'s current id, whose base moved since, and runs a pass,
/// which takes its selection again on the base: the fresh id.
async fn reselected(w: &mut RootsWorld, n: u64) -> String {
    let old = approve(w, n).await;
    w.pass().await;
    let fresh = w.id(n);
    assert_ne!(fresh, old);
    fresh
}

#[tokio::test]
async fn roots_merged_pr_on_a_base_moved_off_its_head_is_not_planned() {
    let mut w = RootsWorld::new(&[NET_APP, DNS], false).await;
    let n = w.open(NET_APP.name).await;
    let m = w.open(DNS.name).await;
    move_main(&w, &json!({ "head_of": n })).await;
    // then force-moved to the other PR's head, which holds no commit of n's
    move_main(&w, &json!({ "head_of": m })).await;
    assert_eq!(w.pull(n).await["merged"], true);
    reselected(&mut w, n).await;
    let (made, before) = (w.created().await.len(), starts(&w).len());
    approve(&mut w, n).await;
    w.pass().await;
    w.pass().await;
    assert!(w.record(n).approved.unwrap().merge.is_none());
    assert_eq!((w.created().await.len(), starts(&w).len()), (made, before));
}

/// PR `n` merged by moving main to its head (`by`, given `n`) then a later
/// commit: its selection holds, a fresh id is given, and its roots are
/// planned on main's tip itself, no commit created.
async fn merged_pr_planned_on_a_later_base(by: fn(u64) -> Value) {
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let n = w.open(NET_APP.name).await;
    move_main(&w, &by(n)).await;
    assert_eq!(w.pull(n).await["changed_files"], NET_APP.files.len());
    let later = w.push("main", &[("README.md", "a later commit\n")]).await;
    reselected(&mut w, n).await;
    let (made, before) = (w.created().await.len(), starts(&w).len());
    approve(&mut w, n).await;
    w.pass().await;
    let approved = w.record(n).approved.unwrap();
    assert_eq!(approved.merge.as_deref(), Some(later.as_str()));
    assert_eq!(w.created().await.len(), made);
    let network = starts(&w)[before].clone();
    let run = sandcastle_core::roots::run_read(&*w.h.store, &network.run);
    assert_eq!(run.unwrap().unwrap().1.merge, later);
}

#[tokio::test]
async fn roots_merged_pr_on_a_base_after_its_head_is_planned_there() {
    merged_pr_planned_on_a_later_base(|n| json!({ "head_of": n })).await;
}

/// The same, main fast-forwarded to the PR's head branch by name.
#[tokio::test]
async fn roots_pr_merged_by_a_fast_forward_is_planned_on_the_later_base() {
    merged_pr_planned_on_a_later_base(|_| json!({ "to": NET_APP.name })).await;
}

#[tokio::test]
async fn roots_base_moved_to_the_merge_commit_before_an_apply_is_selected_again() {
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let plans = FakePlans::new();
    let (n, first) = planned(&mut w, NET_APP.name, &plans).await;
    let (base, old) = (w.main().await, w.id(n));
    let merge = w.record(n).approved.unwrap().merge.unwrap();
    // someone else advances main to Sandcastle's merge commit itself
    let github = &w.f.github;
    let token = github.write_token(PLATFORM, &[PLATFORM.into()]).await;
    let token = token.unwrap();
    let moved = github.advance_branch(PLATFORM, "main", &base, &merge, &token);
    assert_eq!(moved.await.unwrap(), Advance::Advanced);
    apply_by_comment(&mut w, APPROVER, n, &first).await;
    w.pass().await;
    assert!(applies(&w).is_empty());
    let fresh = w.id(n);
    assert_ne!(fresh, old);
    assert_eq!(w.record(n).base_sha, merge);
    assert!(w.record(n).void_sets.contains(&first));
}
