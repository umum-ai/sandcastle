//! A numeric request id equal to a comment's id: each command keeps its own
//! record and its own comment, their markers apart; the receipts stay one
//! namespace, so the comment's command is answered `request_id_reused`.

use super::*;

#[tokio::test]
async fn a_numeric_request_id_and_a_comment_of_that_id_keep_their_own_comments() {
    let h = harness();
    let create = json!({"basis": "demo/hello#1"});
    let (status, handle) = rest(&h, "POST", "/stagings", Some("4242"), Some(create)).await;
    assert_eq!(status, 200, "{handle}");
    let rest_comment = comment(&h, 1, "4242");
    assert_eq!(yaml(&rest_comment)["seq"], 1);

    // a comment whose id is that number: its first post is declined
    h.comments.permit(REPO, AGENT, "write");
    *h.comments.refuse.lock().unwrap() = true;
    let event = comment_event(4242, REPO, 1, "sandcastle create hello-1 web=main", h.now());
    assert_eq!(deliver_to(h.router.clone(), &event).await, 202);
    *h.comments.refuse.lock().unwrap() = false;
    h.ops.publish().await;

    let all = h.comments.on(REPO, 1);
    assert_eq!(all.len(), 2, "{all:#?}");
    let reply = all
        .iter()
        .find(|c| c.body.ends_with(&marker("4242")))
        .unwrap();
    assert_ne!(reply.id, rest_comment.id);
    assert!(
        reply.body.contains("(`request_id_reused`)"),
        "{}",
        reply.body
    );
    let ours = comment(&h, 1, "4242");
    assert_eq!(ours.id, rest_comment.id);
    assert_eq!(yaml(&ours)["seq"], 1);
    assert_eq!(yaml(&ours)["name"], "hello-1");
}

#[tokio::test]
async fn a_comment_of_that_id_on_the_same_command_leaves_the_rest_comment_its_seqs_end() {
    let h = harness();
    let create = json!({"basis": "demo/hello#1"});
    let (status, handle) = rest(&h, "POST", "/stagings", Some("4242"), Some(create)).await;
    assert_eq!(status, 200, "{handle}");
    let rest_comment = comment(&h, 1, "4242");

    // the same command by a comment whose id is that number: the receipt's
    // answer, seq 1; its first post is declined
    h.comments.permit(REPO, AGENT, "write");
    *h.comments.refuse.lock().unwrap() = true;
    let event = comment_event(4242, REPO, 1, "sandcastle create", h.now());
    assert_eq!(deliver_to(h.router.clone(), &event).await, 202);
    *h.comments.refuse.lock().unwrap() = false;
    assert_eq!(h.run("hello-1", 1).await.status, Status::Ready);
    // seq 2 before any pass: seq 1's end is kept for both replies
    let update = json!({"name": "hello-1", "overrides": {"web": "main"}});
    let (status, handle) = rest(&h, "POST", "/stagings", Some("u2"), Some(update)).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(2)));
    h.ops.publish().await;

    let ours = comment(&h, 1, "4242");
    assert_eq!(ours.id, rest_comment.id);
    let all = h.comments.on(REPO, 1);
    let reply = all.iter().find(|c| c.body.ends_with(&marker("4242")));
    let reply = reply.unwrap();
    assert_ne!(reply.id, ours.id);
    for shown in [yaml(&ours), yaml(reply)] {
        assert_eq!(
            (&shown["seq"], &shown["status"]),
            (&json!(1), &json!("ready"))
        );
    }
    // both hold the end now: the journal keeps it no longer
    let journal = &h.store.dump()["journal/hello-1"];
    let journal: Value = serde_json::from_slice(&journal.value).unwrap();
    assert_eq!(journal["kept"], json!({}), "{journal:#}");
}

#[tokio::test]
async fn a_comment_on_the_pr_with_the_same_command_follows_the_same_seq() {
    let h = harness();
    let create = json!({"basis": "demo/hello#3"});
    let (status, handle) = rest(&h, "POST", "/stagings", Some("4242"), Some(create)).await;
    assert_eq!(status, 200, "{handle}");

    // the delivery says the basis is a pull request; the REST command did
    // not: the same command still, under the same receipt
    h.comments.permit(REPO, AGENT, "write");
    let mut event = comment_event(4242, REPO, 3, "sandcastle create", h.now());
    event["issue"]["pull_request"] = json!({"url": "http://github.test/repos/demo/hello/pulls/3"});
    assert_eq!(deliver_to(h.router.clone(), &event).await, 202);
    assert_eq!(h.run("hello-3", 1).await.status, Status::Ready);
    h.ops.publish().await;

    let ours = comment(&h, 3, "4242");
    let all = h.comments.on(REPO, 3);
    let reply = all.iter().find(|c| c.body.ends_with(&marker("4242")));
    let reply = reply.unwrap();
    assert_ne!(reply.id, ours.id);
    for shown in [yaml(&ours), yaml(reply)] {
        assert_eq!(
            (&shown["name"], &shown["seq"], &shown["status"]),
            (&json!("hello-3"), &json!(1), &json!("ready"))
        );
    }
}

#[tokio::test]
async fn a_comment_of_the_same_command_after_its_seqs_end_was_released_shows_that_end() {
    let h = harness();
    let create = json!({"basis": "demo/hello#1"});
    let (status, handle) = rest(&h, "POST", "/stagings", Some("4242"), Some(create)).await;
    assert_eq!(status, 200, "{handle}");
    assert_eq!(h.run("hello-1", 1).await.status, Status::Ready);
    // the REST comment shows seq 1's end and releases it: no reply of that
    // comment id is recorded yet
    h.ops.publish().await;
    let rest_comment = comment(&h, 1, "4242");
    assert_eq!(yaml(&rest_comment)["status"], "ready");
    let update = json!({"name": "hello-1", "overrides": {"web": "main"}});
    let (status, handle) = rest(&h, "POST", "/stagings", Some("u2"), Some(update)).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(2)));

    h.comments.permit(REPO, AGENT, "write");
    let event = comment_event(4242, REPO, 1, "sandcastle create", h.now());
    assert_eq!(deliver_to(h.router.clone(), &event).await, 202);
    h.ops.publish().await;

    let ours = comment(&h, 1, "4242");
    assert_eq!(ours, rest_comment);
    let all = h.comments.on(REPO, 1);
    let reply = all.iter().find(|c| c.body.ends_with(&marker("4242")));
    let reply = reply.unwrap();
    assert_ne!(reply.id, ours.id);
    assert!(
        reply.body.starts_with("> sandcastle create\n\n"),
        "{}",
        reply.body
    );
    assert_eq!(
        (&yaml(reply)["seq"], &yaml(reply)["status"]),
        (&json!(1), &json!("ready"))
    );
}

#[tokio::test]
async fn a_sibling_refused_after_the_rest_comment_took_the_end_leaves_nothing_kept() {
    let h = harness();
    let create = json!({"basis": "demo/hello#1"});
    let (status, handle) = rest(&h, "POST", "/stagings", Some("4242"), Some(create)).await;
    assert_eq!(status, 200, "{handle}");
    // a comment of that id with another command, held once its record is
    // written: it has not moved on when the REST comment takes the end
    h.comments.permit(REPO, AGENT, "write");
    let (reached, release) = h.faults.hold("after-reply-record");
    let delivery = tokio::spawn({
        let router = h.router.clone();
        let event = comment_event(4242, REPO, 1, "sandcastle create hello-1 web=main", h.now());
        async move { deliver_to(router, &event).await }
    });
    reached.await.unwrap();
    assert_eq!(h.run("hello-1", 1).await.status, Status::Ready);
    let update = json!({"name": "hello-1", "overrides": {"web": "main"}});
    let (status, handle) = rest(&h, "POST", "/stagings", Some("u2"), Some(update)).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(2)));
    h.ops.publish().await;
    assert_eq!(yaml(&comment(&h, 1, "4242"))["status"], "ready");
    release.send(()).unwrap();
    assert_eq!(delivery.await.unwrap(), 202);

    let reply = h.comments.on(REPO, 1);
    let reply = reply.iter().find(|c| c.body.ends_with(&marker("4242")));
    assert!(reply.unwrap().body.contains("(`request_id_reused`)"));
    let journal = &h.store.dump()["journal/hello-1"];
    let journal: Value = serde_json::from_slice(&journal.value).unwrap();
    assert_eq!(journal["kept"], json!({}), "{journal:#}");
}
