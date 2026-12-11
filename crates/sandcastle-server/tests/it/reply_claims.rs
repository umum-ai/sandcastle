//! The claim of a reply in the Store (PRD §6.5, §7.5): `serve` and
//! `sandcastle reconcile` on one Store, two publishers each with a process
//! identity of its own, never write the same reply at once nor post a
//! second reply for one comment within the grace; a dead holder's claim is
//! taken over; a POST is settled before another is made; `sandcastle
//! reconcile` posts and edits the replies owed. On the real router and core,
//! the in-memory Store, the clock the test moves and the GitHub double of
//! the bot's comments.

use crate::common;

use common::{Harness, comment_event, deliver_to};
use sandcastle_core::{
    providers::IssueComment,
    replies::{self, GITHUB_ANSWER, POST_GRACE, Reply, marker},
    staging::Status,
    store::Store,
};
use serde_json::Value;

const REPO: &str = "demo/hello";

/// Delivers comment `id` with `body` on issue `number` of [`REPO`].
async fn comment(h: &Harness, id: u64, number: u64, body: &str) -> u16 {
    deliver_to(
        h.router.clone(),
        &comment_event(id, REPO, number, body, h.now()),
    )
    .await
}

/// The one comment of issue `number` ending with the marker of comment
/// `id`, and no other bot comment there.
fn reply(h: &Harness, number: u64, id: u64) -> IssueComment {
    let all = h.comments.on(REPO, number);
    let [reply] = all.as_slice() else {
        panic!("{all:#?}")
    };
    assert!(reply.body.ends_with(&marker(&id.to_string())), "{reply:?}");
    reply.clone()
}

/// The record of the reply to comment `id`.
fn record(h: &Harness, id: u64) -> Reply {
    replies::read(&*h.store, &id.to_string())
        .unwrap()
        .unwrap()
        .1
}

fn posts(h: &Harness) -> usize {
    *h.comments.posts.lock().unwrap()
}

/// `serve`'s first POST of a reply is held; `sandcastle reconcile` beside it
/// leaves the live claim alone. The POST goes unanswered: neither posts
/// again within the grace; after it, one posts, once.
#[tokio::test]
async fn two_publishers_with_a_blocked_post_and_an_advanced_clock_post_one_reply() {
    let h = Harness::new();
    let reconcile = h.new_ops();
    let _release = h.comments.hold();
    let (router, event) = (
        h.router.clone(),
        comment_event(3001, REPO, 1, "sandcastle list", h.now()),
    );
    let delivery = tokio::spawn(async move { deliver_to(router, &event).await });
    h.comments.holding.notified().await;
    assert_eq!(record(&h, 3001).holder.as_ref(), Some(&h.ops.me));
    assert_eq!(reconcile.publish().await, [] as [String; 0]);
    assert_eq!(record(&h, 3001).holder.as_ref(), Some(&h.ops.me));

    h.clock.until_sleeping(1).await;
    h.advance(GITHUB_ANSWER.as_secs());
    assert_eq!(delivery.await.unwrap(), 202);
    let pending = record(&h, 3001);
    assert_eq!((&pending.holder, pending.comment), (&None, None));
    assert!(pending.posting.is_some());

    h.advance(POST_GRACE.as_secs() - GITHUB_ANSWER.as_secs() - 1);
    assert_eq!(reconcile.publish().await, [] as [String; 0]);
    assert_eq!(h.ops.publish().await, [] as [String; 0]);
    assert_eq!(posts(&h), 1);

    h.advance(1);
    let mut done = reconcile.publish().await;
    done.extend(h.ops.publish().await);
    let posted = reply(&h, 1, 3001);
    assert_eq!(
        done,
        [format!("reply to comment 3001: comment {}", posted.id)]
    );
    assert_eq!(posts(&h), 2);
    let settled = record(&h, 3001);
    assert_eq!(
        (settled.comment, settled.posting, settled.holder),
        (Some(posted.id), None, None)
    );
}

/// A claim whose holder lives is left alone however old; once its holder
/// is dead, another publisher takes it over and posts.
#[tokio::test]
async fn a_dead_holders_claim_is_taken_over_never_a_live_ones() {
    let h = Harness::new();
    *h.comments.refuse.lock().unwrap() = true;
    assert_eq!(comment(&h, 3101, 1, "sandcastle list").await, 202);
    *h.comments.refuse.lock().unwrap() = false;
    let holder = h.executor.process();
    let (generation, mut owed) = replies::read(&*h.store, "3101").unwrap().unwrap();
    owed.holder = Some(holder.clone());
    let value = serde_json::to_vec(&owed).unwrap();
    h.store.put("replies/3101", &value, generation).unwrap();

    let reconcile = h.new_ops();
    h.advance(24 * 3600);
    assert_eq!(reconcile.publish().await, [] as [String; 0]);
    assert_eq!(h.ops.publish().await, [] as [String; 0]);
    assert_eq!(record(&h, 3101), owed);

    h.executor.kill(&holder);
    let done = reconcile.publish().await;
    let posted = reply(&h, 1, 3101);
    assert_eq!(
        done,
        [format!("reply to comment 3101: comment {}", posted.id)]
    );
    assert_eq!(record(&h, 3101).holder, None);
}

/// `serve` dies while its POST is unanswered; the publisher that takes its
/// claim over finds no comment and waits; the POST's comment shows only
/// then, and is recorded by its marker within the grace: no second reply.
#[tokio::test]
async fn a_post_whose_comment_shows_after_the_takeover_is_adopted_by_its_marker() {
    let h = Harness::new();
    let reconcile = h.new_ops();
    let _release = h.comments.hold();
    let (router, event) = (
        h.router.clone(),
        comment_event(3201, REPO, 1, "sandcastle list", h.now()),
    );
    let serve = tokio::spawn(async move { deliver_to(router, &event).await });
    h.comments.holding.notified().await;
    assert_eq!(reconcile.publish().await, [] as [String; 0]);

    h.executor.kill(&h.ops.me);
    assert_eq!(reconcile.publish().await, [] as [String; 0]);
    let pending = record(&h, 3201);
    assert_eq!((&pending.holder, pending.comment), (&None, None));
    assert!(pending.posting.is_some(), "its POST is not settled");
    assert_eq!(h.comments.on(REPO, 1), [] as [IssueComment; 0]);

    let landed = h.comments.land();
    h.advance(POST_GRACE.as_secs() / 2);
    assert_eq!(
        reconcile.publish().await,
        [format!("reply to comment 3201: comment {landed}")]
    );
    assert_eq!(reply(&h, 1, 3201).id, landed);
    assert_eq!(posts(&h), 1);
    let settled = record(&h, 3201);
    assert_eq!((settled.comment, settled.posting), (Some(landed), None));
    serve.abort();
    h.advance(POST_GRACE.as_secs());
    assert_eq!(reconcile.publish().await, [] as [String; 0]);
    assert_eq!(posts(&h), 1);
}

/// GitHub's refusal of a POST settles it: the next attempt posts at once,
/// with no grace.
#[tokio::test]
async fn a_definite_refusal_is_retried_at_once() {
    let h = Harness::new();
    *h.comments.refuse.lock().unwrap() = true;
    assert_eq!(comment(&h, 3301, 1, "sandcastle list").await, 202);
    let refused = record(&h, 3301);
    assert_eq!((refused.comment, refused.posting), (None, None));
    assert_eq!(posts(&h), 1);

    *h.comments.refuse.lock().unwrap() = false;
    let done = h.new_ops().publish().await;
    let posted = reply(&h, 1, 3301);
    assert_eq!(
        done,
        [format!("reply to comment 3301: comment {}", posted.id)]
    );
    assert_eq!(posts(&h), 2);
}

/// With `serve` stopped, `sandcastle reconcile` posts a reply never written
/// and edits a create's reply to show its seq's end.
#[tokio::test]
async fn sandcastle_reconcile_posts_a_reply_never_written_and_edits_one_written() {
    let h = Harness::new();
    assert_eq!(comment(&h, 3402, 2, "sandcastle create").await, 202);
    let created = reply(&h, 2, 3402);
    *h.comments.refuse.lock().unwrap() = true;
    assert_eq!(comment(&h, 3401, 1, "sandcastle list").await, 202);
    assert_eq!(h.comments.on(REPO, 1), [] as [IssueComment; 0]);
    h.executor.kill(&h.ops.me);
    *h.comments.refuse.lock().unwrap() = false;
    assert_eq!(h.run("hello-2", 1).await.status, Status::Ready);

    let done = sandcastle_server::reconcile(&h.new_ops()).await;
    let listed = reply(&h, 1, 3401);
    for line in [
        format!("reply to comment 3401: comment {}", listed.id),
        format!("reply to comment 3402: edited comment {}", created.id),
    ] {
        assert!(done.contains(&line), "{done:#?}");
    }
    let edited = reply(&h, 2, 3402);
    assert_eq!(edited.id, created.id);
    let (_, block) = edited.body.split_once("```yaml\n").unwrap();
    let block: Value = serde_yaml::from_str(block.split_once("```").unwrap().0).unwrap();
    assert_eq!(block["status"], "ready");
    assert!(record(&h, 3402).ended);
}

/// `serve`'s POST of a create's reply is on its way when the seq comes to
/// wait for an approval; `sandcastle reconcile` finds the reply claimed and is
/// over. `serve`, once answered, edits the comment itself: no other pass runs.
#[tokio::test]
async fn a_publisher_goes_again_for_one_that_found_its_reply_claimed() {
    let h = Harness::new();
    h.change_stack("infra-new");
    let reconcile = h.new_ops();
    let release = h.comments.hold();
    let (router, event) = (
        h.router.clone(),
        comment_event(3501, REPO, 1, "sandcastle create", h.now()),
    );
    let delivery = tokio::spawn(async move { deliver_to(router, &event).await });
    h.comments.holding.notified().await;
    let waiting = h.run("hello-1", 1).await;
    assert_eq!(waiting.status, Status::AwaitingApproval);
    assert_eq!(reconcile.publish().await, [] as [String; 0]);
    release.send(()).unwrap();
    assert_eq!(delivery.await.unwrap(), 202);

    let body = reply(&h, 1, 3501).body;
    assert!(body.contains("status: awaiting_approval"), "{body}");
    assert_eq!(posts(&h), 1);
    let shown = record(&h, 3501);
    assert!(shown.shown && !shown.again, "{shown:?}");
}
