//! An outcome an apply recorded counts before a pass publishes it
//! (docs/root-applies.md#the-apply-run), under `serve`'s own loop: after a
//! push or a hand merge delivered while the apply stands between its two
//! roots, or once its run ended and no pass read it yet, after a merge no
//! delivery tells of, and after its run is killed.

use sandcastle_core::roots::drift_read;

use crate::common::roots_world::PLATFORM;

use super::*;

use applying::{apply_link, shows};
use flow::{admit, approved, are, read};
use flow_world::{Flow, Stopped};
use holding::{holder, last_plan, move_main, pr};
use planning::{APPROVER, NET_DNS, opened};
use unlock::comment_unlock;

/// A PR whose set of `dns` and `network` is admitted, its run not run: the
/// world, the PR and its set.
async fn admitted() -> (Flow, u64, String) {
    let mut f = Flow::new(&[NET_DNS]).await;
    let n = approved(&mut f, NET_DNS.name).await;
    f.run_plan().await;
    let set = admit(&f, n).await;
    (f, n, set)
}

/// [`admitted`], its run between its roots: `dns` applied, or failed when
/// `fails`.
async fn between(fails: bool) -> (Flow, u64, String, Stopped) {
    let (f, n, set) = admitted().await;
    if fails {
        let mut failing = f.plans.apply_fails.lock().unwrap();
        failing.push("roots/dns".into());
    }
    let running = f.stop_between_roots().await;
    f.plans.apply_fails.lock().unwrap().clear();
    (f, n, set, running)
}

/// A push that changes `dns` no more is delivered: every root of `applied`
/// stays selected, `applied_unmerged` with its own set and merge commit.
async fn pushed(f: &mut Flow, n: u64, set: &str, applied: &[&str]) {
    let merge = f.record(n).approved.unwrap().merge.unwrap();
    f.push(NET_DNS.name, &[("roots/dns/main.tf", "# dns\n")])
        .await;
    f.push_delivered(n).await;
    let now = f.record(n);
    assert_eq!(now.roots, ["dns", "network"]);
    let mut kept: Vec<_> = (now.unmerged.iter())
        .map(|u| (&*u.root, &*u.set, &*u.merge))
        .collect();
    kept.sort_unstable();
    let own: Vec<_> = applied.iter().map(|r| (*r, set, &*merge)).collect();
    assert_eq!(kept, own, "its own set and merge commit");
    let states = read(f, n).await;
    for root in applied {
        assert!(states.contains(&are(&[(root, "applied_unmerged")])[0]));
    }
}

#[tokio::test]
async fn a_push_between_the_roots_keeps_the_applied_one() {
    let (mut f, n, set, stopped) = between(false).await;
    pushed(&mut f, n, &set, &["dns"]).await;
    // the run goes on, its approval void: what it applies shows too
    f.go_on(stopped).await;
    let both = are(&[("dns", "applied_unmerged"), ("network", "applied_unmerged")]);
    assert_eq!(read(&f, n).await, both);
}

/// The push leaves out the root whose apply is to come: it is selected
/// again once that apply recorded it.
#[tokio::test]
async fn a_root_applied_after_a_push_left_it_out_is_selected_again() {
    let (mut f, n, set, stopped) = between(false).await;
    f.push(NET_DNS.name, &[("roots/network/main.tf", "# network\n")])
        .await;
    f.push_delivered(n).await;
    assert_eq!(f.record(n).roots, ["dns"]);
    f.go_on(stopped).await;
    let both = are(&[("dns", "applied_unmerged"), ("network", "applied_unmerged")]);
    assert_eq!(read(&f, n).await, both);
    assert!(f.record(n).unmerged.iter().all(|u| u.set == set));
}

#[tokio::test]
async fn a_push_before_the_publication_keeps_each_applied_root() {
    let (mut f, n, set) = admitted().await;
    f.end_apply().await;
    pushed(&mut f, n, &set, &["dns", "network"]).await;
}

/// PR `n` merged by hand, its `dns` applied and `network` not: the drift
/// entry, the red status and the issue name `network` alone.
async fn names_network_alone(mut f: Flow, n: u64) {
    let merged = drift::merge_by_hand(&mut f, n).await;
    f.follow().await;
    let (_, drift) = drift_read(&*f.h.store, PLATFORM).unwrap();
    let entry = &drift.merges[&pr(n)];
    assert_eq!(entry.roots.keys().collect::<Vec<_>>(), ["network"]);
    let (state, description, _) = drift::status(&f, &merged).await.expect("a status");
    assert_eq!(
        (&*state, &*description),
        ("failure", "Merged before its roots were applied: network")
    );
    let (_, body) = drift::issue(&f).await.expect("a drift issue");
    let line = format!("**not applied**: `network` of {}", pr(n));
    assert!(body.contains(&line), "{body}");
}

#[tokio::test]
async fn a_hand_merge_between_the_roots_names_the_outstanding_one() {
    let (f, n, _, _running) = between(false).await;
    names_network_alone(f, n).await;
}

#[tokio::test]
async fn a_hand_merge_before_the_publication_names_the_failed_root() {
    let (f, n, _) = admitted().await;
    let network = "roots/network".to_owned();
    f.plans.apply_fails.lock().unwrap().push(network);
    f.end_apply().await;
    names_network_alone(f, n).await;
}

/// No drift was ever reported of PR `n`, merged at `commit`, and it is
/// recorded merged.
async fn merged_without_drift(f: &Flow, n: u64, commit: &str) {
    assert!(f.record(n).approved.unwrap().merged);
    assert_eq!(holder(f, "dns"), None);
    let (_, drift) = drift_read(&*f.h.store, PLATFORM).unwrap();
    assert!(drift.merges.is_empty(), "{drift:?}");
    assert_eq!(drift::issue(f).await, None);
    let path = format!("/repos/{PLATFORM}/statuses/{commit}");
    let seen = f.seen.lock().unwrap().clone();
    assert!(seen.iter().all(|s| s.path != path), "no status was set");
}

/// Every root applied, no pass told of it yet: a hand merge delivered then
/// is no drift.
#[tokio::test]
async fn a_hand_merge_of_applied_roots_is_no_drift() {
    let (mut f, n, _) = admitted().await;
    f.end_apply().await;
    // no pass reads the PR before the clock moves: its next read is the
    // delivery's, over once that is answered
    let pull = format!("/repos/{PLATFORM}/pulls/{n}");
    let reads = |f: &Flow| (f.seen.lock().unwrap().iter().filter(|s| s.path == pull)).count();
    let before = reads(&f);
    let merged = drift::merge(&f, n, "squash").await;
    while reads(&f) == before {
        f.f.answers.recv().await.unwrap();
    }
    f.follow().await;
    merged_without_drift(&f, n, &merged).await;
}

/// The same with no delivery: the pass that the run's end makes finds it.
#[tokio::test]
async fn a_base_moved_to_the_head_of_applied_roots_is_no_drift() {
    let (f, n, _) = admitted().await;
    f.end_apply().await;
    move_main(&f, &json!({ "head_of": n })).await;
    let head = f.main().await;
    assert_eq!(head, f.record(n).head);
    f.follow().await;
    merged_without_drift(&f, n, &head).await;
}

#[tokio::test]
async fn a_killed_apply_is_unlocked_and_merges() {
    let (mut f, n, _, running) = between(false).await;
    f.kill_apply(running).await;
    f.follow().await;
    let body = f.reply(n).await;
    assert!(shows(&body, "dns", "applied"), "{body}");
    assert!(shows(&body, "network", "**apply interrupted**"), "{body}");
    let output = opened(&f, &apply_link(&body, "dns")).await;
    assert!(output.contains("applied."), "{output}");
    for root in ["dns", "network"] {
        assert_eq!(holder(&f, root), Some(pr(n)));
    }
    comment_unlock(&mut f, APPROVER, n, "network").await;
    f.seconds(1).await;
    assert_eq!(last_plan(&f), ["network"]);
    f.run_plan().await;
    admit(&f, n).await;
    f.run_apply().await;
    assert!(f.record(n).approved.unwrap().merged);
    let applies = f.plans.applies();
    let applies = |root: &str| {
        let of = applies.iter().filter(|a| a.request.dir.ends_with(root));
        of.count()
    };
    assert_eq!((applies("roots/dns"), applies("roots/network")), (1, 1));
}

/// A root that failed before the kill keeps its failure and its output.
#[tokio::test]
async fn a_killed_apply_keeps_a_failed_root() {
    let (f, n, _, running) = between(true).await;
    f.kill_apply(running).await;
    f.follow().await;
    let states = are(&[("dns", "failed"), ("network", "apply_interrupted")]);
    assert_eq!(read(&f, n).await, states);
    let body = f.reply(n).await;
    assert!(shows(&body, "dns", "**apply failed**"), "{body}");
    assert!(shows(&body, "network", "**apply interrupted**"), "{body}");
    let output = opened(&f, &apply_link(&body, "dns")).await;
    assert!(output.contains("apply failed"), "{output}");
    for root in ["dns", "network"] {
        assert_eq!(holder(&f, root), Some(pr(n)));
    }
}
