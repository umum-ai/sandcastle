//! A base moved by someone else between Sandcastle's read and its write
//! (PRD §14, docs/roots.md): the write is refused and the base left there;
//! each applied root reads `applied_unmerged`, the reply keeps what was
//! applied on which merge commit and asks for a new approval of the
//! selection taken again on the new base. A base moved to the PR's head
//! merges the PR on GitHub: holding the very tree the roots were applied
//! from, it is recorded merged there; moved on by another commit since, its
//! roots are planned on the base's tip itself and recorded merged there,
//! with no `updateRefs` either way.

use crate::common::{
    root_plans::FakePlans,
    roots_world::{PLATFORM, RootsWorld},
};

use super::*;

use applying::{AGENT, applied, offered};
use holding::{holder, move_main};
use merge_advance::{applied_both, arm_move, update_refs};
use planning::{APPROVER, NET_APP, approve, published, run, starts};
use status::{states, status};

/// Both roots of PR `n` read `applied_unmerged` in its status and its
/// reply, each on the merge commit `merge` it was applied on, the old sets
/// `sets` struck through, and a new approval id bound to the base now asks
/// for an approval of the selection holding both: the new id.
async fn unmerged(w: &RootsWorld, n: u64, sets: &[String; 2], merge: &str, old: &str) -> String {
    let main = w.main().await;
    assert_ne!(main, merge);
    let pr = w.record(n);
    let new = w.id(n);
    assert_ne!(new, old);
    let bound = approval_id(&format!("{PLATFORM}#{n}"), &pr.head, &main, pr.selection);
    assert_eq!(
        (new.as_str(), pr.roots.as_slice()),
        (
            bound.as_str(),
            ["network".to_owned(), "app".to_owned()].as_slice()
        )
    );
    assert!(pr.approved.is_none());
    let (_, read) = status(w, AGENT, n).await;
    let shown = [("network", "applied_unmerged"), ("app", "applied_unmerged")];
    let shown: Vec<(String, String)> = shown
        .iter()
        .map(|(a, b)| ((*a).into(), (*b).into()))
        .collect();
    assert_eq!(states(&read), shown, "{read}");
    for (root, set) in read["roots"].as_array().unwrap().iter().zip(sets) {
        assert_eq!(
            (root["merge_commit"].as_str(), root["set"].as_str()),
            (Some(merge), Some(set.as_str()))
        );
    }
    assert_eq!(
        (read["merged"].as_bool(), read["approved"].as_bool()),
        (Some(false), Some(false))
    );
    let body = w.reply(n).await;
    for (root, set) in ["network", "app"].iter().zip(sets) {
        let line = format!(
            "- `{root}`: `applied_unmerged`, applied by `demo-approver` from the plan set ~~`{set}`~~ on the \
             merge commit `{merge}`"
        );
        assert!(body.contains(&line), "{body}");
    }
    assert!(
        body.contains(&format!(
            "Waiting for an approver's approval under the id `{new}`"
        )),
        "{body}"
    );
    assert!(body.contains(&format!("~~`{old}`~~")), "{body}");
    new
}

#[tokio::test]
async fn roots_moved_base_reads_applied_unmerged() {
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let plans = FakePlans::new();
    let (n, sets, _) = applied_both(&mut w, &plans).await;
    let (old, merge) = (w.id(n), w.record(n).approved.unwrap().merge.unwrap());
    arm_move(
        &w,
        json!({"files": {"README.md": "moved by someone else\n"}}),
    )
    .await;
    w.pass().await;
    assert_eq!(update_refs(&w).await, 1);
    let pull = w.pull(n).await;
    assert_eq!(pull["merged"], json!(false), "{pull}");
    unmerged(&w, n, &sets, &merge, &old).await;
}

/// A PR of [`NET_APP`] both of whose roots were applied, its base moved to
/// its head by someone else, then on by a commit of their own, before a
/// pass looks: the PR, its old sets, the merge commit they were applied on
/// and the old id.
async fn moved_to_head(
    w: &mut RootsWorld,
    plans: &std::sync::Arc<FakePlans>,
) -> (u64, [String; 2], String, String) {
    let (n, sets, _) = applied_both(w, plans).await;
    let (old, merge) = (w.id(n), w.record(n).approved.unwrap().merge.unwrap());
    move_main(w, &json!({ "head_of": n })).await;
    w.push("main", &[("README.md", "someone else's\n")]).await;
    w.pass().await;
    assert_eq!(update_refs(w).await, 0);
    (n, sets, merge, old)
}

#[tokio::test]
async fn roots_base_moved_to_the_head_reads_applied_unmerged() {
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let plans = FakePlans::new();
    let (n, sets, merge, old) = moved_to_head(&mut w, &plans).await;
    let pull = w.pull(n).await;
    assert_eq!(
        (pull["merged"].as_bool(), pull["mergeable"].is_null()),
        (Some(true), true),
        "{pull}"
    );
    let (code, files) =
        w.f.read(&format!("/repos/{PLATFORM}/pulls/{n}/files"))
            .await;
    assert_eq!(code, 200);
    let names: Vec<&str> = files
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["filename"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["roots/app/main.tf", "roots/network/main.tf"]);
    unmerged(&w, n, &sets, &merge, &old).await;
}

/// Every root applied, its base moved to its head by someone else, found by
/// the pass before its write or by the write refused: the very tree
/// applied, so the PR is recorded merged there, its roots not asked again.
#[tokio::test]
async fn roots_base_moved_to_the_head_once_applied_reads_merged() {
    for armed in [false, true] {
        let mut w = RootsWorld::new(&[NET_APP], false).await;
        let plans = FakePlans::new();
        let (n, _, _) = applied_both(&mut w, &plans).await;
        let (id, head) = (w.id(n), w.record(n).head);
        if armed {
            arm_move(&w, json!({ "head_of": n })).await;
        } else {
            move_main(&w, &json!({ "head_of": n })).await;
        }
        w.pass().await;
        assert_eq!(update_refs(&w).await, u64::from(armed));
        let approved = w.record(n).approved.unwrap();
        assert!(approved.merged && w.record(n).unmerged.is_empty());
        assert_eq!((approved.merge, w.id(n)), (Some(head.clone()), id));
        let body = w.reply(n).await;
        assert!(body.contains("the pull request is merged"), "{body}");
        assert!(body.contains(&head), "{body}");
        w.pass().await;
        assert_eq!(holder(&w, "network"), None);
    }
}

#[tokio::test]
async fn roots_status_on_a_base_moved_to_the_head() {
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let plans = FakePlans::new();
    let (n, _, merge, _) = moved_to_head(&mut w, &plans).await;
    let (code, read) = status(&w, APPROVER, n).await;
    assert_eq!(code, 200, "{read}");
    let tip = w.main().await;
    assert_eq!(read["github"], json!({"merged": true, "base_tip": tip}));
    assert_eq!(
        (read["merged"].as_bool(), read["merge_commit"].is_null()),
        (Some(false), true)
    );
    for root in read["roots"].as_array().unwrap() {
        assert_eq!(
            (root["state"].as_str(), root["merge_commit"].as_str()),
            (Some("applied_unmerged"), Some(merge.as_str()))
        );
    }
}

#[tokio::test]
async fn roots_base_at_the_head_is_planned_and_recorded_merged() {
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let plans = FakePlans::new();
    let (n, _, _, _) = moved_to_head(&mut w, &plans).await;
    let (head, made, before) = (w.main().await, w.created().await.len(), starts(&w).len());
    let id = approve(&mut w, n).await;
    w.pass().await;
    // planned on the base's tip itself: no commit made
    assert_eq!(
        w.record(n).approved.unwrap().merge.as_deref(),
        Some(head.as_str())
    );
    assert_eq!(w.created().await.len(), made);
    let body = w.reply(n).await;
    assert!(body.contains("holds the head"), "{body}");
    let network = starts(&w)[before].clone();
    let run_record = sandcastle_core::roots::run_read(&*w.h.store, &network.run)
        .unwrap()
        .unwrap()
        .1;
    assert_eq!(run_record.merge, head);
    assert!(run(&w, &network, &plans).await.is_some());
    let [set] = offered(&published(&w, n).await).try_into().unwrap();
    applied(&mut w, n, &set, &plans).await;
    let app = starts(&w)[before + 1].clone();
    assert!(run(&w, &app, &plans).await.is_some());
    let [set] = offered(&published(&w, n).await).try_into().unwrap();
    let body = applied(&mut w, n, &set, &plans).await;
    assert!(
        body.contains(&format!(
            "the pull request is merged: the base branch `main` is at the merge commit `{head}`"
        )),
        "{body}"
    );
    assert_eq!(
        (update_refs(&w).await, w.main().await, w.id(n)),
        (0, head.clone(), id)
    );
    let (_, read) = status(&w, APPROVER, n).await;
    assert_eq!(
        (read["merged"].as_bool(), read["merge_commit"].as_str()),
        (Some(true), Some(head.as_str())),
        "{read}"
    );
    let applied = [("network", "applied"), ("app", "applied")];
    let applied: Vec<(String, String)> = applied
        .iter()
        .map(|(a, b)| ((*a).into(), (*b).into()))
        .collect();
    assert_eq!(states(&read), applied);
}
