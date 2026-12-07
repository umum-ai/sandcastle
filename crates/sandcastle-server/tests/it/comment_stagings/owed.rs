//! Edits a pass owes: refused, lost, after a restart, and never of a comment
//! that is not the bot's recorded reply.

use super::*;
use crate::common::block;

#[tokio::test]
async fn an_edit_refused_by_github_stays_owed_and_a_later_pass_makes_it() {
    let h = Harness::new();
    let _serve = h.serve_background();
    h.clock.until_sleeping(1).await;
    h.change_stack("infra-new");
    assert_eq!(comment(&h, 1701, 1, "sandcastle create").await, 202);
    let posted = reply(&h, 1, 1701);
    let waiting = h.run("hello-1", 1).await;
    assert_eq!(waiting.status, Status::AwaitingApproval);
    *h.comments.refuse.lock().unwrap() = true;
    h.tick().await;
    let asked = h.comments.edits.lock().unwrap().clone();
    let [(id, body)] = asked.as_slice() else {
        panic!("{asked:?}")
    };
    assert_eq!(*id, posted.id);
    assert!(body.contains("status: awaiting_approval"), "{body}");
    assert_eq!(reply(&h, 1, 1701), posted, "the comment unchanged");
    assert!(!record(&h, 1701).shown);

    let (status, _) = h.approve_as(APPROVER, &waiting.approval.unwrap().id).await;
    assert_eq!(status, 200);
    assert_eq!(h.run("hello-1", 1).await.status, Status::Ready);
    *h.comments.refuse.lock().unwrap() = false;
    h.tick().await;
    let ended = reply(&h, 1, 1701);
    assert_eq!(ended.id, posted.id);
    assert_eq!(yaml(&ended)["status"], "ready");
    assert!(record(&h, 1701).shown);
    h.tick().await;
    assert_eq!(edits(&h, posted.id), 2);
}

#[tokio::test]
async fn an_edit_whose_answer_was_lost_is_settled_after_a_restart_not_made_again() {
    let mut h = Harness::new();
    assert_eq!(comment(&h, 1801, 1, "sandcastle create").await, 202);
    let posted = reply(&h, 1, 1801);
    h.run("hello-1", 1).await;
    *h.comments.withhold.lock().unwrap() = true;
    assert!(publish(&h).await.is_empty(), "no answer: not recorded");
    assert_eq!(yaml(&reply(&h, 1, 1801))["status"], "ready", "applied");
    assert!(!record(&h, 1801).shown);

    h.restart();
    *h.comments.withhold.lock().unwrap() = false;
    assert_eq!(
        publish(&h).await,
        [format!("reply to comment 1801: comment {}", posted.id)]
    );
    assert!(record(&h, 1801).shown);
    assert_eq!(edits(&h, posted.id), 1);
    assert_eq!(publish(&h).await, [] as [String; 0]);
}

#[tokio::test]
async fn a_restarted_serve_brings_the_reply_of_a_converging_seq_to_its_end() {
    let mut h = Harness::new();
    assert_eq!(comment(&h, 1901, 1, "sandcastle create").await, 202);
    let posted = reply(&h, 1, 1901);
    h.restart();
    assert_eq!(h.run("hello-1", 1).await.status, Status::Ready);
    publish(&h).await;
    let ended = reply(&h, 1, 1901);
    assert_eq!(
        (ended.id, yaml(&ended)["status"].clone()),
        (posted.id, json!("ready"))
    );
}

/// Only the bot's own recorded reply is ever edited: not another comment
/// carrying its marker, nor a recorded comment that is not the bot's.
#[tokio::test]
async fn no_edit_touches_a_comment_that_is_not_the_bots_recorded_reply() {
    use sandcastle_core::store::Store;
    let h = Harness::new();
    assert_eq!(comment(&h, 2101, 1, "sandcastle create").await, 202);
    let posted = reply(&h, 1, 2101);
    let forged = IssueComment {
        id: 42,
        login: "demo-agent".into(),
        bot: false,
        body: format!("a quote\n\n{}", marker("2101")),
    };
    let on = |c: IssueComment| (REPO.to_owned(), 1, c);
    h.comments.posted.lock().unwrap().push(on(forged.clone()));
    h.run("hello-1", 1).await;
    publish(&h).await;
    assert_eq!(edited(&h), [posted.id]);

    // a record pointing at another's comment is not edited
    assert_eq!(
        comment(&h, 2102, 1, "sandcastle create hello-1 web=feature").await,
        202
    );
    let (generation, mut owed) = replies::read(&*h.store, "2102").unwrap().unwrap();
    (owed.comment, owed.shown) = (Some(42), false);
    let value = serde_json::to_vec(&owed).unwrap();
    h.store.put("replies/2102", &value, generation).unwrap();
    h.run("hello-1", 2).await;
    publish(&h).await;
    assert_eq!(edited(&h), [posted.id]);
    let still: Vec<_> = h
        .comments
        .on(REPO, 1)
        .into_iter()
        .filter(|c| c.id == 42)
        .collect();
    assert_eq!(still, [forged]);
    assert_eq!(block(h.get("hello-1").await.unwrap()).status, Status::Ready);
}
