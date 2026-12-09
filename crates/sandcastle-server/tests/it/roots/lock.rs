//! A root's lock (PRD §14, docs/roots.md#the-roots-holds): the admission
//! of an apply holds every root of its set for its PR, in one write; a
//! root another PR holds is neither planned nor applied for a PR until
//! that hold ends, and then planned afresh with no new command.

use sandcastle_core::roots::apply_read;

use crate::common::{root_plans::FakePlans, roots_world::RootsWorld};

use super::*;

use applying::{applies, apply_by_comment, apply_start, rest_apply, rest_apply_keyed, run_apply};
use holding::{
    ALL, NET, asks_approval, close, hold, holder, last_plan, locks, move_main, passes, plan_next,
    plan_pr, pr, root_of, waits_for,
};
use planning::{APPROVER, NET_DNS, approve, published, starts};
use status::status;

#[tokio::test]
async fn a_held_root_waits_for_its_holder() {
    let mut w = RootsWorld::new(&[ALL, NET], false).await;
    let plans = FakePlans::new();
    let one = w.open(ALL.name).await;
    let (two, set) = plan_pr(&mut w, NET.name, &plans).await;
    hold(&mut w, two, &set).await;
    approve(&mut w, one).await;
    w.pass().await;
    // its first set holds dns alone: network is held, app follows it
    assert_eq!(last_plan(&w), ["dns"]);
    plan_next(&w, one, &plans).await;
    let body = w.reply(one).await;
    assert!(applying::shows(&body, "dns", "planned"), "{body}");
    assert!(waits_for(&body, "network", two, true), "{body}");
    assert!(waits_for(&body, "app", two, false), "{body}");
    let (code, st) = status(&w, APPROVER, one).await;
    assert_eq!(code, 200, "{st}");
    for root in ["network", "app"] {
        let r = root_of(&st, root);
        assert_eq!(
            (&r["state"], &r["waits_for"]),
            (&json!("waiting_for_holder"), &json!(pr(two))),
            "{st}"
        );
        // named and linked: the holder's page on GitHub's web
        let link = format!("/{}", pr(two).replacen('#', "/pull/", 1));
        let url = r["waits_for_url"].as_str().unwrap_or_default();
        assert!(url.starts_with("http") && url.ends_with(&link), "{st}");
    }
    let held = root_of(&st, "network")["holder_url"]
        .as_str()
        .map(str::to_owned);
    assert_eq!(
        held.as_deref(),
        root_of(&st, "app")["waits_for_url"].as_str(),
        "{st}"
    );
    assert_eq!(root_of(&st, "app")["holder_url"], Value::Null, "{st}");
    assert_eq!(root_of(&st, "dns")["state"], "planned", "{st}");
    // over further passes nothing more is planned
    let before = starts(&w).len();
    w.pass().await;
    assert_eq!(starts(&w).len(), before);
}

#[tokio::test]
async fn a_published_set_waits_once_its_root_is_held() {
    let mut w = RootsWorld::new(&[NET_DNS, NET], false).await;
    let plans = FakePlans::new();
    let (one, old) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    let (two, set) = plan_pr(&mut w, NET.name, &plans).await;
    hold(&mut w, two, &set).await;
    let refused = apply_by_comment(&mut w, APPROVER, one, &old).await;
    assert!(
        refused.contains("(`root_held`)") && refused.contains(&pr(two)),
        "{refused}"
    );
    // a pass plans its other ready root alone, which voids the old set
    assert_eq!(last_plan(&w), ["dns"]);
    let dns = plan_next(&w, one, &plans).await;
    assert_ne!(dns, old);
    let (code, refused) = rest_apply(&w, APPROVER, &old).await;
    assert_eq!((code, &refused["code"]), (409, &json!("void_plan_set")));
    let body = w.reply(one).await;
    assert!(waits_for(&body, "network", two, true), "{body}");
    let (code, applied) = rest_apply(&w, APPROVER, &dns).await;
    assert_eq!(code, 200, "{applied}");
    assert_eq!(applied["roots"], json!(["dns"]));
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &dns), &plans).await);
    let body = published(&w, one).await;
    assert!(applying::shows(&body, "dns", "applied"), "{body}");
    assert!(waits_for(&body, "network", two, true), "{body}");
}

#[tokio::test]
async fn the_status_shows_each_roots_holder() {
    let mut w = RootsWorld::new(&[NET_DNS, NET], false).await;
    let plans = FakePlans::new();
    let one = w.open(NET_DNS.name).await;
    let (two, set) = plan_pr(&mut w, NET.name, &plans).await;
    let (_, st) = status(&w, APPROVER, two).await;
    assert_eq!(root_of(&st, "network")["holder"], Value::Null, "{st}");
    hold(&mut w, two, &set).await;
    let (_, st) = status(&w, APPROVER, two).await;
    let network = root_of(&st, "network");
    assert_eq!(
        (&network["holder"], &network["waits_for"]),
        (&json!(pr(two)), &Value::Null),
        "{st}"
    );
    let (_, st) = status(&w, 0, one).await;
    assert_eq!(root_of(&st, "network")["holder"], json!(pr(two)), "{st}");
    assert_eq!(root_of(&st, "dns")["holder"], Value::Null, "{st}");
}

#[tokio::test]
async fn an_apply_of_a_held_root_is_refused() {
    let mut w = RootsWorld::new(&[NET_DNS, NET], false).await;
    let plans = FakePlans::new();
    let (one, old) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    let (two, set) = plan_pr(&mut w, NET.name, &plans).await;
    hold(&mut w, two, &set).await;
    let before = locks(&w);
    let refused = apply_by_comment(&mut w, APPROVER, one, &old).await;
    assert!(refused.contains("(`root_held`)"), "{refused}");
    let (code, refused) = rest_apply(&w, APPROVER, &old).await;
    assert_eq!((code, &refused["code"]), (409, &json!("root_held")));
    let message = refused["message"].as_str().unwrap();
    assert!(message.contains(&pr(two)), "{message}");
    // nothing admitted, no hold left
    assert!(apply_read(&*w.h.store, &old).unwrap().is_none());
    assert_eq!(locks(&w), before);
    assert_eq!(holder(&w, "dns"), None);
    w.pass().await;
    assert_eq!(applies(&w).len(), 1);
}

#[tokio::test]
async fn competing_admissions_hold_whole_sets() {
    let mut w = RootsWorld::new(&[NET_DNS, NET], false).await;
    let plans = FakePlans::new();
    let (one, both) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    let (two, set) = plan_pr(&mut w, NET.name, &plans).await;
    // #1's admission read and judged, #2's admitted meanwhile
    let (reached, release) = w.h.faults.hold("before-root-hold");
    let first = {
        let router = w.f.router.clone();
        let request = axum::http::Request::post(format!("/v1/plan-sets/{both}/apply"))
            .header("authorization", format!("Bearer {}", w.token(APPROVER)))
            .body(axum::body::Body::empty())
            .unwrap();
        tokio::spawn(async move { crate::common::send(router, request).await })
    };
    reached.await.unwrap();
    let (code, won) = rest_apply_keyed(&w, APPROVER, &set, Some("second")).await;
    assert_eq!(code, 200, "{won}");
    release.send(()).unwrap();
    let (code, lost) = first.await.unwrap();
    assert_eq!(code, 409, "{lost}");
    assert!(
        lost.contains("root_held") && lost.contains(&pr(two)),
        "{lost}"
    );
    assert_eq!(holder(&w, "network"), Some(pr(two)));
    assert_eq!(holder(&w, "dns"), None);
    assert!(apply_read(&*w.h.store, &both).unwrap().is_none());
    w.pass().await;
    let started: Vec<String> = applies(&w).into_iter().map(|s| s.run).collect();
    assert_eq!(started, [set]);
    assert!(w.reply(one).await.contains("waits for"));
}

#[tokio::test]
async fn an_admission_commits_once() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    // stopped before its commit point: no hold, nothing to run
    let reached = w.h.faults.arm("before-root-hold");
    tokio::select! {
        biased;
        _ = reached => {}
        answer = rest_apply_keyed(&w, APPROVER, &set, Some("once")) => panic!("{answer:?}"),
    }
    assert_eq!((holder(&w, "dns"), holder(&w, "network")), (None, None));
    assert!(apply_read(&*w.h.store, &set).unwrap().is_none());
    w.pass().await;
    assert!(applies(&w).is_empty());
    // stopped after it, its answer lost: every hold, one admission
    let reached = w.h.faults.arm("after-root-hold");
    tokio::select! {
        biased;
        _ = reached => {}
        answer = rest_apply_keyed(&w, APPROVER, &set, Some("once")) => panic!("{answer:?}"),
    }
    assert_eq!(holder(&w, "dns"), Some(pr(n)));
    assert_eq!(holder(&w, "network"), Some(pr(n)));
    let (code, again) = rest_apply_keyed(&w, APPROVER, &set, Some("once")).await;
    assert_eq!(code, 200, "{again}");
    assert_eq!(
        (&again["id"], &again["by"]),
        (&json!(set), &json!("demo-approver"))
    );
    w.pass().await;
    let (code, retried) = rest_apply_keyed(&w, APPROVER, &set, Some("once")).await;
    assert_eq!((code, &retried), (200, &again));
    w.pass().await;
    assert_eq!(applies(&w).len(), 1);
    assert_eq!(locks(&w).taken("network"), 1);
}

#[tokio::test]
async fn a_released_root_is_planned_for_the_waiting_pr() {
    let mut w = RootsWorld::new(&[NET_DNS, NET], false).await;
    let plans = FakePlans::new();
    let (one, old) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    let (two, set) = plan_pr(&mut w, NET.name, &plans).await;
    hold(&mut w, two, &set).await;
    let dns = plan_next(&w, one, &plans).await;
    // #2's apply ends, a pass advances its base and records its merge
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    let planned = plans.planned().len();
    passes(&w, 5).await;
    assert!(w.record(two).approved.unwrap().merged);
    assert_eq!(holder(&w, "network"), None);
    // #1 approved still, carried by that end, planned afresh on its new
    // merge commit
    let approved = w.record(one).approved.unwrap();
    assert_eq!(approved.carried, Some(pr(two)));
    assert_eq!(last_plan(&w), ["dns", "network"]);
    let fresh = plan_next(&w, one, &plans).await;
    assert_eq!(plans.planned().len(), planned + 2);
    for void in [&old, &dns] {
        let (code, refused) = rest_apply(&w, APPROVER, void).await;
        assert_eq!((code, &refused["code"]), (409, &json!("void_plan_set")));
    }
    let (code, applied) = rest_apply(&w, APPROVER, &fresh).await;
    assert_eq!(code, 200, "{applied}");
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &fresh), &plans).await);
    let body = published(&w, one).await;
    assert!(applying::shows(&body, "network", "applied"), "{body}");
}

#[tokio::test]
async fn a_hand_merged_holder_releases_the_waiting_pr() {
    let mut w = RootsWorld::new(&[planning::NET_APP, NET], false).await;
    let plans = FakePlans::new();
    let (two, set) = plan_pr(&mut w, NET.name, &plans).await;
    hold(&mut w, two, &set).await;
    let one = w.open(planning::NET_APP.name).await;
    approve(&mut w, one).await;
    w.pass().await;
    let before = starts(&w).len();
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    // someone merges #2 by hand, and more, before Sandcastle records it
    move_main(&w, &json!({ "head_of": two })).await;
    w.push("main", &[("README.md", "more\n")]).await;
    for _ in 0..3 {
        w.pass().await;
        assert!(!asks_approval(&w, one).await, "{}", w.reply(one).await);
        assert!(w.reply(one).await.contains(&pr(two)));
    }
    assert_eq!(starts(&w).len(), before);
    // #2 approved again, planned on the base itself, applied: its merge
    // is recorded and its hold ends
    approve(&mut w, two).await;
    w.pass().await;
    let again = plan_next(&w, two, &plans).await;
    hold(&mut w, two, &again).await;
    assert!(run_apply(&w, &apply_start(&w, &again), &plans).await);
    while !w.record(two).approved.unwrap().merged {
        w.pass().await;
    }
    // someone else's commit on main before #2's hold is released: the
    // carried approval goes on to the selection on that base too
    assert_eq!(holder(&w, "network"), Some(pr(two)));
    w.push("main", &[("README.md", "someone else's commit\n")])
        .await;
    for _ in 0..5 {
        w.pass().await;
        assert!(!asks_approval(&w, one).await, "{}", w.reply(one).await);
    }
    assert_eq!(w.record(one).base_sha, w.main().await);
    assert_eq!(last_plan(&w), ["network"]);
    let start = starts(&w).last().unwrap().clone();
    let run = sandcastle_core::roots::run_read(&*w.h.store, &start.run);
    assert_eq!(run.unwrap().unwrap().1.basis, pr(one));
}

#[tokio::test]
async fn a_carried_approval_has_limits() {
    // pushed while it waits
    let mut w = RootsWorld::new(&[planning::NET_APP, NET], false).await;
    let plans = FakePlans::new();
    let (two, set) = plan_pr(&mut w, NET.name, &plans).await;
    hold(&mut w, two, &set).await;
    let one = w.open(planning::NET_APP.name).await;
    approve(&mut w, one).await;
    w.pass().await;
    w.push_delivered(one).await;
    assert!(!asks_approval(&w, one).await, "{}", w.reply(one).await);
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    passes(&w, 5).await;
    assert!(w.record(two).approved.unwrap().merged);
    assert!(asks_approval(&w, one).await, "{}", w.reply(one).await);
    assert!(w.record(one).approved.is_none());

    // a root its last approval did not select
    let mut w = RootsWorld::new(&[NET, NET_DNS], false).await;
    let (two, set) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    hold(&mut w, two, &set).await;
    let one = w.open(NET.name).await;
    approve(&mut w, one).await;
    w.pass().await;
    let current = sandcastle_core::control::current(&*w.h.store)
        .unwrap()
        .unwrap()
        .1;
    let (from, to) = (
        "{name: dns, repo: demo/hello, path: roots/dns}",
        "{name: dns, repo: demo/hello, path: roots/dns, include: ['roots/network/**']}",
    );
    assert!(current.content.contains(from));
    w.h.reconfigure(&current.content.replace(from, to));
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    passes(&w, 5).await;
    assert!(w.record(two).approved.unwrap().merged);
    assert_eq!(w.record(one).roots, ["dns", "network"]);
    assert!(asks_approval(&w, one).await, "{}", w.reply(one).await);
}

/// PR `n` of [`NET`] planned, applied and its run ended, no pass since:
/// the world, the PR's number and its set.
async fn applied_net(plans: &std::sync::Arc<FakePlans>) -> (RootsWorld, u64, String) {
    let mut w = RootsWorld::new(&[NET], false).await;
    let (n, set) = plan_pr(&mut w, NET.name, plans).await;
    hold(&mut w, n, &set).await;
    assert!(run_apply(&w, &apply_start(&w, &set), plans).await);
    (w, n, set)
}

#[tokio::test]
async fn a_hold_outlives_close_interrupt_and_a_moved_base() {
    let plans = FakePlans::new();
    // closed without merging
    let (w, n, _) = applied_net(&plans).await;
    close(&w, n).await;
    passes(&w, 3).await;
    assert_eq!(holder(&w, "network"), Some(pr(n)));
    let body = w.reply(n).await;
    assert!(
        body.contains("closed without merging") && body.contains("Held by this"),
        "{body}"
    );

    // its apply interrupted
    let mut w = RootsWorld::new(&[NET], false).await;
    let (n, set) = plan_pr(&mut w, NET.name, &plans).await;
    hold(&mut w, n, &set).await;
    w.h.executor.kill(&apply_start(&w, &set).id);
    passes(&w, 3).await;
    assert_eq!(holder(&w, "network"), Some(pr(n)));
    let body = w.reply(n).await;
    assert!(
        body.contains("apply interrupted") && body.contains("Held by this"),
        "{body}"
    );

    // applied, its base moved by someone else first
    let (w, n, _) = applied_net(&plans).await;
    w.push("main", &[("README.md", "someone else's commit\n")])
        .await;
    passes(&w, 3).await;
    assert_eq!(holder(&w, "network"), Some(pr(n)));
    let body = w.reply(n).await;
    assert!(
        body.contains("applied_unmerged") && body.contains("Held by this"),
        "{body}"
    );
}

#[tokio::test]
async fn a_closed_pr_never_advances_its_base() {
    let plans = FakePlans::new();
    let (w, n, _) = applied_net(&plans).await;
    let main = w.main().await;
    close(&w, n).await;
    passes(&w, 2).await;
    assert_eq!(merge_advance::update_refs(&w).await, 0);
    assert_eq!(w.main().await, main);
    assert_eq!(holder(&w, "network"), Some(pr(n)));
    assert!(!w.record(n).approved.unwrap().merged);
    let body = w.reply(n).await;
    assert!(body.contains("closed without merging"), "{body}");
}
