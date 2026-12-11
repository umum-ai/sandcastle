//! The reply's marker: another bot's comment that carries it does not
//! stand for the reply.

use super::*;

/// Another bot's comment ending with an owed reply's marker is not taken for
/// Sandcastle's reply: the pass posts it, once.
#[tokio::test]
async fn another_bots_comment_with_the_marker_does_not_stand_for_the_reply() {
    let h = Harness::new();
    *h.comments.refuse.lock().unwrap() = true;
    assert_eq!(
        deliver(&h, &event(951, REPO, 1, "sandcastle list", h.now())).await,
        202
    );
    let forged = IssueComment {
        id: 42,
        login: "demo-bot[bot]".into(),
        bot: true,
        body: format!("not the reply\n\n{}", marker("951")),
    };
    h.comments
        .posted
        .lock()
        .unwrap()
        .push((REPO.into(), 1, forged));
    *h.comments.refuse.lock().unwrap() = false;

    let done = h.ops.publish().await;
    let ours: Vec<_> = h
        .comments
        .on(REPO, 1)
        .into_iter()
        .filter(|c| c.id != 42)
        .collect();
    let [reply] = ours.as_slice() else {
        panic!("{ours:#?}")
    };
    assert_eq!(reply.login, common::BOT);
    assert!(reply.body.ends_with(&marker("951")), "{reply:?}");
    assert_eq!(
        done,
        [format!("reply to comment 951: comment {}", reply.id)]
    );
    let (_, record) = replies::read(&*h.store, "951").unwrap().unwrap();
    assert_eq!(record.comment, Some(reply.id));
    assert_eq!(h.ops.publish().await, [] as [String; 0]);
    assert_eq!(h.comments.on(REPO, 1).len(), 2);
}
