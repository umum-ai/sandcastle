//! The last text of a PR's reply (engineering/interfaces.md): once an apply has ended and
//! the passes it caused are over, the comment on GitHub shows its outcome,
//! whichever of the passes that overlapped wrote it last, and whenever GitHub
//! made an edit whose answer was lost.

use axum::http::StatusCode;
use sandcastle_core::replies::{self, POST_GRACE};

use crate::common::{
    app::ops_on,
    root_plans::FakePlans,
    roots_world::{PLATFORM, RootsWorld, basis},
};

use super::*;

use applying::{apply_by_comment, apply_link, apply_start, planned, run_apply, shows};
use planning::{APPROVER, NET_APP, opened};

/// A PR whose apply of `network` was admitted, no pass run since: the PR, the
/// set and the path of its reply's comment on GitHub.
async fn admitted(w: &mut RootsWorld, plans: &Arc<FakePlans>) -> (u64, String, String) {
    let (n, set) = planned(w, NET_APP.name, plans).await;
    apply_by_comment(w, APPROVER, n, &set).await;
    let id = reply_id(&basis(PLATFORM, n));
    let reply = replies::read(&*w.h.store, &id).unwrap().unwrap().1;
    let comment = reply.comment.unwrap();
    let path = format!("/repos/{PLATFORM}/issues/comments/{comment}");
    (n, set, path)
}

/// The comment on GitHub shows `network` applied, its link opening the
/// apply's output.
async fn shows_the_outcome(w: &RootsWorld, n: u64) {
    let body = w.reply(n).await;
    assert!(shows(&body, "network", "applied"), "{body}");
    let output = opened(w, &apply_link(&body, "network")).await;
    assert!(output.contains("apply"), "{output}");
}

/// A pass whose edit carries `applying` is held at GitHub; the apply ends and
/// the passes of another process take its outcome up, finding the first
/// `dead` or living; the edit is let go, and no pass runs after.
async fn overlapped(dead: bool) {
    let mut w = RootsWorld::new(&[NET_APP]).await;
    let plans = FakePlans::new();
    let (n, set, comment) = admitted(&mut w, &plans).await;
    // GitHub fails the edit of the pass that starts the run: the next pass
    // owes it, and makes it as its last step
    w.down(Some(&comment));
    w.pass().await;
    w.down(None);
    w.gate.arm("PATCH", &comment);
    let first = {
        let ops = w.f.ops.clone();
        tokio::spawn(async move { sandcastle_server::reconcile(&ops).await })
    };
    w.gate.reached.notified().await;
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    if dead {
        w.h.executor.alive.lock().unwrap().remove(&w.f.ops.me);
    }
    let other = ops_on(&w.h, w.f.ops.settings.clone(), &w.f.github);
    for _ in 0..2 {
        sandcastle_server::reconcile(&other).await;
    }
    let before = w.reply(n).await;
    assert_eq!(shows(&before, "network", "applied"), dead, "{before}");
    w.gate.release.notify_one();
    first.await.unwrap();
    shows_the_outcome(&w, n).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roots_reply_shows_the_outcome_whose_pass_found_another_edit_on_its_way() {
    overlapped(false).await;
}

/// The same, the first pass judged dead while its edit is on its way.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roots_reply_shows_the_outcome_an_edit_of_a_pass_judged_dead_came_after() {
    overlapped(true).await;
}

/// An edit whose answer was lost is made by GitHub only after the outcome was
/// shown: a pass finds the older text and mends it, and once the grace is
/// over asks no more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roots_reply_shows_the_outcome_though_a_lost_edit_lands_after_it() {
    let mut w = RootsWorld::new(&[NET_APP]).await;
    let plans = FakePlans::new();
    let (n, set, comment) = admitted(&mut w, &plans).await;
    let lost = StatusCode::GATEWAY_TIMEOUT;
    w.gate.answer("PATCH", &comment, lost);
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    w.pass().await;
    shows_the_outcome(&w, n).await;
    w.land().await;
    let late = w.reply(n).await;
    assert!(shows(&late, "network", "applying"), "{late}");

    w.h.clock.advance(POST_GRACE);
    w.pass().await;
    shows_the_outcome(&w, n).await;
    w.seen.lock().unwrap().clear();
    w.pass().await;
    let seen = w.seen.lock().unwrap().clone();
    let asked = seen.iter().filter(|s| s.path.contains("/comments"));
    assert_eq!(asked.count(), 0, "{seen:#?}");
}
