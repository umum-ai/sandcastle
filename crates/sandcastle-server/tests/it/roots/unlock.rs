//! Check an approver's unlock by comment and REST, including replay and the
//! holding PR's reply.
//!
//! Plan interrupted and `applied_unmerged` roots again. Resume PRs waiting for
//! the hold to end.
//!
//! See `engineering/roots.md#unlock`.

use std::sync::Arc;

use axum::{body::Body, extract::Request};
use sandcastle_local::fake_github::{BOTS, USERS};

use crate::common::{
    root_plans::FakePlans,
    roots_world::{PLATFORM, RootsWorld},
};

use super::*;

use applying::{AGENT, applies, apply_by_comment, apply_start, rest_apply, run_apply};
use holding::{NET, close, hold, holder, last_plan, passes, plan_next, plan_pr, pr};
use planning::{APPROVER, NET_DNS, published};

/// `POST /v1/root-locks/demo/hello/{root}/unlock` as `user`, with the
/// `Idempotency-Key` `key` if any: its status and JSON.
pub async fn rest_unlock(
    w: &RootsWorld,
    user: usize,
    root: &str,
    key: Option<&str>,
) -> (u16, Value) {
    let request = Request::post(format!("/v1/root-locks/{PLATFORM}/{root}/unlock"))
        .header("authorization", format!("Bearer {}", w.token(user)));
    let request = match key {
        Some(key) => request.header("idempotency-key", key),
        None => request,
    };
    let (status, body) = send(w.f.router.clone(), request.body(Body::empty()).unwrap()).await;
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

/// `sandcastle unlock-root demo/hello <root>` commented on PR `n` as
/// `user`: the reply.
pub async fn comment_unlock(w: &mut RootsWorld, user: usize, n: u64, root: &str) -> String {
    let body = format!("sandcastle unlock-root {PLATFORM} {root}");
    w.comment(user, PLATFORM, n, &body).await
}

/// The demo account outside `allow` and no approver, which may write.
const OUTSIDER: usize = 1;

/// The demo account in `allow` that may not write to the repository.
const READER: usize = 3;

/// PR `n` of [`NET`] planned, applied (its run ended), then closed before
/// a pass advanced its base: it holds `network` with no apply under way.
async fn closed_holder(plans: &Arc<FakePlans>) -> (RootsWorld, u64) {
    let mut w = RootsWorld::new(&[NET, NET_DNS]).await;
    let (n, set) = plan_pr(&mut w, NET.name, plans).await;
    hold(&mut w, n, &set).await;
    assert!(run_apply(&w, &apply_start(&w, &set), plans).await);
    close(&w, n).await;
    passes(&w, 2).await;
    assert_eq!(holder(&w, "network"), Some(pr(n)));
    (w, n)
}

#[tokio::test]
async fn an_approver_releases_a_root() {
    let plans = FakePlans::new();
    // by comment, on a PR of the root's repository
    let (mut w, n) = closed_holder(&plans).await;
    let answer = comment_unlock(&mut w, APPROVER, n, "network").await;
    for part in [
        &format!("pr: {}", pr(n)),
        "root: network",
        "replanned: false",
    ] {
        assert!(answer.contains(part), "{answer}");
    }
    assert_eq!(holder(&w, "network"), None);
    let body = published(&w, n).await;
    assert!(
        body.contains("`network`: released from this pull request by `demo-approver`'s unlock"),
        "{body}"
    );
    // over REST
    let (w, n) = closed_holder(&plans).await;
    let (code, released) = rest_unlock(&w, APPROVER, "network", None).await;
    assert_eq!(code, 200, "{released}");
    assert_eq!(
        (&released["pr"], &released["root"], &released["repo"]),
        (&json!(pr(n)), &json!("network"), &json!(PLATFORM))
    );
    assert_eq!(holder(&w, "network"), None);
    let body = published(&w, n).await;
    assert!(body.contains("released from this pull request"), "{body}");
}

#[tokio::test]
async fn a_waiting_pr_is_planned_afresh_after_unlock() {
    let mut w = RootsWorld::new(&[NET_DNS, NET]).await;
    let plans = FakePlans::new();
    let (one, old) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    let (two, set) = plan_pr(&mut w, NET.name, &plans).await;
    hold(&mut w, two, &set).await;
    let dns = plan_next(&w, one, &plans).await;
    // #2 applied, then closed unmerged: it holds network until unlocked
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    close(&w, two).await;
    passes(&w, 3).await;
    assert_eq!(holder(&w, "network"), Some(pr(two)));
    let planned = plans.planned().len();
    let (code, released) = rest_unlock(&w, APPROVER, "network", None).await;
    assert_eq!(code, 200, "{released}");
    w.pass().await;
    // #1's unapplied set is planned again with network, no new command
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
    assert_eq!(holder(&w, "network"), Some(pr(one)));
    assert!(run_apply(&w, &apply_start(&w, &fresh), &plans).await);
    let body = published(&w, one).await;
    assert!(applying::shows(&body, "network", "applied"), "{body}");
}

#[tokio::test]
async fn a_replayed_unlock_answers_the_same() {
    let plans = FakePlans::new();
    let (mut w, _) = closed_holder(&plans).await;
    let (code, first) = rest_unlock(&w, APPROVER, "network", Some("unlock-network")).await;
    assert_eq!(code, 200, "{first}");
    // another PR takes network since
    let (one, set) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    hold(&mut w, one, &set).await;
    assert_eq!(holder(&w, "network"), Some(pr(one)));
    let again = rest_unlock(&w, APPROVER, "network", Some("unlock-network")).await;
    assert_eq!(again, (200, first));
    assert_eq!(holder(&w, "network"), Some(pr(one)));

    // by comment, the same comment taken again (a redelivery, a reply
    // recovered)
    let (mut w, two_again) = closed_holder(&plans).await;
    let answer = comment_unlock(&mut w, APPROVER, two_again, "network").await;
    assert!(answer.contains("replanned"), "{answer}");
    let (_, locks) = sandcastle_core::roots::locks_read(&*w.h.store, PLATFORM).unwrap();
    let (key, first) = locks.unlocks.into_iter().next().unwrap();
    let (_, request) = key.split_once(' ').unwrap();
    let (one, set) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    hold(&mut w, one, &set).await;
    let on = basis(two_again);
    let again =
        w.f.ops
            .unlock_root("demo-approver", PLATFORM, "network", Some(&on), request);
    assert_eq!(again.await, first.given());
    assert_eq!(holder(&w, "network"), Some(pr(one)));

    // a refusal replayed is refused again, though another PR's settled hold
    // could be released now
    let mut w = RootsWorld::new(&[NET]).await;
    let refused = rest_unlock(&w, APPROVER, "network", Some("early")).await;
    assert_eq!(
        (refused.0, &refused.1["code"]),
        (409, &json!("root_not_held"))
    );
    let (n, set) = plan_pr(&mut w, NET.name, &plans).await;
    hold(&mut w, n, &set).await;
    let applying = rest_unlock(&w, APPROVER, "network", Some("soon")).await;
    assert_eq!(
        (applying.0, &applying.1["code"]),
        (409, &json!("root_applying"))
    );
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    close(&w, n).await;
    passes(&w, 2).await;
    for (key, first) in [("early", &refused), ("soon", &applying)] {
        assert_eq!(
            &rest_unlock(&w, APPROVER, "network", Some(key)).await,
            first
        );
        assert_eq!(holder(&w, "network"), Some(pr(n)));
    }
    let (code, released) = rest_unlock(&w, APPROVER, "network", Some("late")).await;
    assert_eq!(code, 200, "{released}");
}

#[tokio::test]
async fn an_unheld_root_is_refused() {
    let mut w = RootsWorld::new(&[NET]).await;
    let plans = FakePlans::new();
    let (n, _) = plan_pr(&mut w, NET.name, &plans).await;
    let (code, refused) = rest_unlock(&w, APPROVER, "network", None).await;
    assert_eq!(
        (code, &refused["code"]),
        (409, &json!("root_not_held")),
        "{refused}"
    );
    let answer = comment_unlock(&mut w, APPROVER, n, "dns").await;
    assert!(answer.contains("(`root_not_held`)"), "{answer}");
}

#[tokio::test]
async fn a_stranger_is_refused() {
    let plans = FakePlans::new();
    let (mut w, n) = closed_holder(&plans).await;
    let (code, refused) = rest_unlock(&w, AGENT, "network", None).await;
    assert_eq!(
        (code, &refused["code"]),
        (403, &json!("not_approver")),
        "{refused}"
    );
    // demo-agent is in `allow`, so its comment is taken, and refused
    let answer = comment_unlock(&mut w, AGENT, n, "network").await;
    assert!(answer.contains("(`not_approver`)"), "{answer}");
    assert_eq!(holder(&w, "network"), Some(pr(n)));
    // demo-outsider is not, may write to the repository, and is told too
    let answer = comment_unlock(&mut w, OUTSIDER, n, "network").await;
    assert!(answer.contains("(`not_approver`)"), "{answer}");
    // any other command of its is no command, nor is an unlock-root of an
    // account that may not write, or of a bot
    let before = w.comments(PLATFORM, n).await.len();
    let [outsider, reader] = [OUTSIDER, READER].map(|user| USERS[user].1);
    let unlock = format!("sandcastle unlock-root {PLATFORM} network");
    for (token, body) in [
        (outsider, "sandcastle unlock network some-lock"),
        (outsider, "sandcastle apply 0123456789abcdef"),
        (outsider, "sandcastle list"),
        (reader, &*unlock),
        (BOTS[0].1, &*unlock),
    ] {
        let path = format!("/repos/{PLATFORM}/issues/{n}/comments");
        let (code, _) = w.post_with(token, &path, &json!({ "body": body })).await;
        assert_eq!(code, 201);
        assert_eq!(w.f.answers.recv().await.unwrap(), 204, "{body}");
    }
    assert_eq!(w.comments(PLATFORM, n).await.len(), before + 5, "no reply");
    assert_eq!(holder(&w, "network"), Some(pr(n)));
    let (_, locks) = sandcastle_core::roots::locks_read(&*w.h.store, PLATFORM).unwrap();
    assert!(locks.unlocks.is_empty() && locks.roots["network"].released.is_none());
}

#[tokio::test]
async fn an_unlock_waits_for_the_apply_outcome() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (n, set) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    let applying = |code: u16, body: &Value| (code, body["code"].clone());
    // admitted, its run not started yet
    let answer = apply_by_comment(&mut w, APPROVER, n, &set).await;
    assert!(answer.contains(&set), "{answer}");
    let (code, refused) = rest_unlock(&w, APPROVER, "network", None).await;
    assert_eq!(
        applying(code, &refused),
        (409, json!("root_applying")),
        "{refused}"
    );
    // running, dns applied and network still pending
    w.pass().await;
    let start = apply_start(&w, &set);
    let reached = w.h.faults.arm("between-root-applies");
    let running = {
        let run = w.f.root_run(&w.h, &start, PLATFORM, &plans);
        let set = start.run.clone();
        tokio::spawn(async move { run.apply(&set).await })
    };
    reached.await.unwrap();
    for root in ["dns", "network"] {
        let (code, refused) = rest_unlock(&w, APPROVER, root, None).await;
        assert_eq!(
            applying(code, &refused),
            (409, json!("root_applying")),
            "{refused}"
        );
    }
    assert_eq!(holder(&w, "network"), Some(pr(n)));
    running.abort();
    assert_eq!(applies(&w).len(), 1);
}

/// The apply of PR `n`'s `set` admitted, its run killed before its first
/// root, and a pass: both its roots `apply interrupted`, held.
async fn interrupt(w: &mut RootsWorld, n: u64, set: &str) {
    hold(w, n, set).await;
    w.h.executor.kill(&apply_start(w, set).id);
    passes(w, 2).await;
    assert_eq!(holder(w, "network"), Some(pr(n)));
    assert_eq!(holder(w, "dns"), Some(pr(n)));
}

#[tokio::test]
async fn unlock_keeps_the_hold_when_reading_the_pr_fails() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (n, set) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    interrupt(&mut w, n, &set).await;
    let key = Some("recover-network");
    *w.h.store.watched.lock().unwrap() = Some(common::Watched {
        faults: [("get roots/prs/".into(), false)].into(),
        ..common::Watched::default()
    });
    let (code, error) = rest_unlock(&w, APPROVER, "network", key).await;
    assert_eq!((code, &error["code"]), (500, &json!("internal")), "{error}");
    assert_eq!(holder(&w, "network"), Some(pr(n)));
    let (code, answer) = rest_unlock(&w, APPROVER, "network", key).await;
    assert_eq!(code, 200, "{answer}");
    assert_eq!(answer["replanned"], true, "{answer}");
    w.pass().await;
    assert_eq!(last_plan(&w), ["network"]);
}

#[tokio::test]
async fn an_interrupted_apply_is_planned_again_and_merges() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (n, first) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    interrupt(&mut w, n, &first).await;
    let main = w.main().await;
    // network unlocked: planned again alone
    let (code, released) = rest_unlock(&w, APPROVER, "network", None).await;
    assert_eq!(
        (code, &released["replanned"]),
        (200, &json!(true)),
        "{released}"
    );
    w.pass().await;
    assert_eq!(last_plan(&w), ["network"]);
    let second = plan_next(&w, n, &plans).await;
    // dns left interrupted keeps the PR from merging, and its reply says so
    let body = published(&w, n).await;
    assert!(
        body.contains("keeps this pull request from merging"),
        "{body}"
    );
    assert_eq!(w.main().await, main);
    // dns unlocked too: the last set holds both, the older ones void
    let answer = comment_unlock(&mut w, APPROVER, n, "dns").await;
    assert!(answer.contains("replanned: true"), "{answer}");
    w.pass().await;
    let mut planned = last_plan(&w);
    planned.sort();
    assert_eq!(planned, ["dns", "network"]);
    let last = plan_next(&w, n, &plans).await;
    for void in [&first, &second] {
        let (code, refused) = rest_apply(&w, APPROVER, void).await;
        assert_eq!(
            (code, &refused["code"]),
            (409, &json!("void_plan_set")),
            "{void}"
        );
    }
    let (code, applied) = rest_apply(&w, APPROVER, &last).await;
    assert_eq!(code, 200, "{applied}");
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &last), &plans).await);
    passes(&w, 3).await;
    assert!(w.record(n).approved.unwrap().merged);
    assert_ne!(w.main().await, main);
    assert_eq!(holder(&w, "network"), None);

    // stopped between its roots: the one applied is not applied again
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (n, set) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    hold(&mut w, n, &set).await;
    let start = apply_start(&w, &set);
    let reached = w.h.faults.arm("between-root-applies");
    let running = {
        let run = w.f.root_run(&w.h, &start, PLATFORM, &plans);
        let set = start.run.clone();
        tokio::spawn(async move { run.apply(&set).await })
    };
    reached.await.unwrap();
    w.h.executor.kill(&start.id);
    running.abort();
    passes(&w, 2).await;
    let interrupted = w.record(n).approved.unwrap().sets[0].apply.clone().unwrap();
    let applied: Vec<&str> = (interrupted.roots.iter())
        .filter(|r| r.state == sandcastle_core::roots::ApplyState::Applied)
        .map(|r| r.root.as_str())
        .collect();
    let [done] = applied.as_slice() else {
        panic!("{interrupted:?}")
    };
    let other = if *done == "dns" { "network" } else { "dns" };
    let (code, _) = rest_unlock(&w, APPROVER, other, None).await;
    assert_eq!(code, 200);
    w.pass().await;
    assert_eq!(last_plan(&w), [other]);
    let again = plan_next(&w, n, &plans).await;
    let (code, _) = rest_apply(&w, APPROVER, &again).await;
    assert_eq!(code, 200);
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &again), &plans).await);
    passes(&w, 3).await;
    assert!(w.record(n).approved.unwrap().merged);
    assert_eq!(plans.applies().len(), 2, "each root applied once");
}

#[tokio::test]
async fn an_interrupted_root_waits_for_its_unlock_over_a_moved_base() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (n, first) = plan_pr(&mut w, NET_DNS.name, &plans).await;
    interrupt(&mut w, n, &first).await;
    w.push("main", &[("README.md", "someone else's commit\n")])
        .await;
    passes(&w, 2).await;
    let main = w.main().await;
    let (code, _) = rest_unlock(&w, APPROVER, "network", None).await;
    assert_eq!(code, 200);
    passes(&w, 2).await;
    // the approval carried by the unlock plans the root unlocked alone
    assert_eq!(last_plan(&w), ["network"]);
    let second = plan_next(&w, n, &plans).await;
    let (code, _) = rest_apply(&w, APPROVER, &second).await;
    assert_eq!(code, 200);
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &second), &plans).await);
    passes(&w, 3).await;
    let body = published(&w, n).await;
    assert!(body.contains("`dns`: **apply interrupted**"), "{body}");
    let (_, status) = status::status(&w, AGENT, n).await;
    assert_eq!(status["roots"][0]["state"], json!("apply_interrupted"));
    assert_eq!(w.main().await, main);
    let (code, _) = rest_unlock(&w, APPROVER, "dns", None).await;
    assert_eq!(code, 200);
    passes(&w, 2).await;
    assert_eq!(last_plan(&w), ["dns"]);
    let last = plan_next(&w, n, &plans).await;
    let (code, _) = rest_apply(&w, APPROVER, &last).await;
    assert_eq!(code, 200);
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &last), &plans).await);
    passes(&w, 3).await;
    assert!(w.record(n).approved.unwrap().merged);
    assert_ne!(w.main().await, main);
}

#[tokio::test]
async fn an_apply_voided_before_its_start_is_unlocked() {
    let mut w = RootsWorld::new(&[NET]).await;
    let plans = FakePlans::new();
    let (n, set) = plan_pr(&mut w, NET.name, &plans).await;
    let (code, _) = rest_apply(&w, APPROVER, &set).await;
    assert_eq!(code, 200);
    // the base moves before a pass starts the run: it never starts
    w.push("main", &[("README.md", "someone else's commit\n")])
        .await;
    passes(&w, 3).await;
    assert!(applies(&w).is_empty());
    assert_eq!(holder(&w, "network"), Some(pr(n)));
    let (code, released) = rest_unlock(&w, APPROVER, "network", None).await;
    assert_eq!(
        (code, &released["replanned"]),
        (200, &json!(true)),
        "{released}"
    );
    passes(&w, 2).await;
    assert_eq!(last_plan(&w), ["network"]);
}

#[tokio::test]
async fn an_applied_unmerged_root_is_planned_again() {
    let mut w = RootsWorld::new(&[NET]).await;
    let plans = FakePlans::new();
    let (n, set) = plan_pr(&mut w, NET.name, &plans).await;
    hold(&mut w, n, &set).await;
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    w.push("main", &[("README.md", "someone else's commit\n")])
        .await;
    passes(&w, 3).await;
    assert!(published(&w, n).await.contains("applied_unmerged"));
    assert_eq!(holder(&w, "network"), Some(pr(n)));
    let planned = plans.planned().len();
    let answer = comment_unlock(&mut w, APPROVER, n, "network").await;
    assert!(answer.contains("replanned: true"), "{answer}");
    passes(&w, 2).await;
    // the unlock carried the approval: planned on the new merge commit
    let approved = w.record(n).approved.expect("carried by the unlock");
    assert_eq!(approved.unlocked.as_deref(), Some("network"));
    assert_eq!(last_plan(&w), ["network"]);
    let again = plan_next(&w, n, &plans).await;
    assert_eq!(plans.planned().len(), planned + 1);
    let (code, applied) = rest_apply(&w, APPROVER, &again).await;
    assert_eq!(code, 200, "{applied}");
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &again), &plans).await);
    passes(&w, 3).await;
    assert!(w.record(n).approved.unwrap().merged);
    assert_eq!(holder(&w, "network"), None);
}
