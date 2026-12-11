//! A reply's seq end when a newer seq comes first: superseded, or kept by
//! the journal for the reply.

use super::*;

#[tokio::test]
async fn a_reply_ends_superseded_when_a_newer_seq_comes_while_it_waits_or_converges() {
    let h = Harness::new();
    h.change_stack("infra-new");
    assert_eq!(comment(&h, 1551, 1, "sandcastle create").await, 202);
    assert_eq!(h.run("hello-1", 1).await.status, Status::AwaitingApproval);
    let update = "sandcastle create hello-1 web=feature";
    assert_eq!(comment(&h, 1552, 1, update).await, 202);
    publish(&h).await;
    let shown = yaml(&reply(&h, 1, 1551));
    assert_eq!(
        (&shown["status"], &shown["superseded_by"], &shown["basis"]),
        (&json!("superseded"), &json!(2), &Value::Null)
    );
    let waited = h.wait("hello-1", 1, 0).await.unwrap();
    assert_eq!(shown, waited);
    assert_eq!(h.get("hello-1").await.unwrap()["basis"], "demo/hello#1");

    // seq 2 still converges: an update over REST supersedes it
    let body = json!({"name": "hello-1", "overrides": {"web": "main"}});
    assert_eq!(
        rest(&h, "demo-agent", "POST", "/stagings", Some(body))
            .await
            .0,
        200
    );
    publish(&h).await;
    let shown = yaml(&reply(&h, 1, 1552));
    assert_eq!(
        (&shown["seq"], &shown["status"], &shown["superseded_by"]),
        (&json!(2), &json!("superseded"), &json!(3))
    );
    assert_eq!(shown["basis"], Value::Null);
    let edited = edits(&h, reply(&h, 1, 1551).id);
    publish(&h).await;
    assert_eq!(edits(&h, reply(&h, 1, 1551).id), edited);
}

/// Each case: the reply's seq ends with comment writes refused, a newer seq
/// comes before any pass, then writes come back: the old reply shows its
/// own seq's end, taken from what the journal kept, and is not edited again.
#[tokio::test]
async fn a_seqs_end_is_kept_for_its_reply_when_a_newer_seq_comes_before_the_pass() {
    let h = Harness::new();
    // ready, then an expiry's down
    let expires = h.now().as_secs() + TTL;
    assert_eq!(comment(&h, 1601, 1, "sandcastle create").await, 202);
    *h.comments.refuse.lock().unwrap() = true;
    h.run("hello-1", 1).await;
    h.advance(expires - h.now().as_secs());
    // the reconciler's pass alone, which publishes no reply
    h.ops.reconcile("sandcastle reconcile").await;
    assert_eq!(h.seq("hello-1").await, 2);
    assert_eq!(journal(&h, "hello-1")["kept"]["1"]["status"], "ready");
    *h.comments.refuse.lock().unwrap() = false;
    publish(&h).await;
    let shown = yaml(&reply(&h, 1, 1601));
    assert_eq!(
        (&shown["seq"], &shown["status"]),
        (&json!(1), &json!("ready"))
    );
    assert_eq!(journal(&h, "hello-1")["kept"], json!({}));
    assert_eq!(journal(&h, "hello-1")["commented"], json!([]));
    h.run("hello-1", 2).await;

    // failed, then an update over REST
    *h.builder.fail.lock().unwrap() = Some("make: *** [all] Error 2\n".into());
    assert_eq!(comment(&h, 1602, 2, "sandcastle create").await, 202);
    *h.comments.refuse.lock().unwrap() = true;
    assert_eq!(h.run("hello-2", 1).await.status, Status::Failed);
    *h.builder.fail.lock().unwrap() = None;
    let body = json!({"name": "hello-2", "overrides": {}});
    assert_eq!(
        rest(&h, "demo-agent", "POST", "/stagings", Some(body))
            .await
            .0,
        200
    );
    *h.comments.refuse.lock().unwrap() = false;
    publish(&h).await;
    let shown = yaml(&reply(&h, 2, 1602));
    assert_eq!(
        (&shown["seq"], &shown["status"]),
        (&json!(1), &json!("failed"))
    );
    assert_eq!(shown["error"]["step"], "build");

    // destroyed, then a create by comment
    assert_eq!(comment(&h, 1603, 2, "sandcastle destroy").await, 202);
    *h.comments.refuse.lock().unwrap() = true;
    assert_eq!(h.run("hello-2", 3).await.status, Status::Destroyed);
    assert_eq!(comment(&h, 1604, 2, "sandcastle create").await, 202);
    assert_eq!(h.seq("hello-2").await, 4);
    *h.comments.refuse.lock().unwrap() = false;
    publish(&h).await;
    let shown = yaml(&reply(&h, 2, 1603));
    assert_eq!(
        (&shown["seq"], &shown["status"]),
        (&json!(3), &json!("destroyed"))
    );
    assert_eq!(yaml(&reply(&h, 2, 1604))["seq"], 4);

    // each old reply shows its end and is not edited again
    let ended: Vec<u64> = [(1, 1601), (2, 1602), (2, 1603)]
        .iter()
        .map(|(n, id)| reply(&h, *n, *id).id)
        .collect();
    let counts: Vec<usize> = ended.iter().map(|c| edits(&h, *c)).collect();
    h.run("hello-2", 4).await;
    h.advance(INTERVAL);
    publish(&h).await;
    let after: Vec<usize> = ended.iter().map(|c| edits(&h, *c)).collect();
    assert_eq!(after, counts);
}

/// A destroy by comment of a destroyed staging is answered with that end,
/// kept under the comment's id until its reply has it: a reply whose first
/// write is lost, or whose receipt's answer is lost, shows it once a create
/// came before the next pass, beside another such reply, and the comment
/// admitted again destroys nothing.
#[tokio::test]
async fn a_destroy_by_comment_of_a_destroyed_staging_keeps_its_end_for_its_reply() {
    let mut h = Harness::new();
    h.create("hello-1", json!({})).await.unwrap();
    h.run("hello-1", 1).await;
    h.call("destroy_staging", json!({"name": "hello-1"}))
        .await
        .unwrap();
    assert_eq!(h.run("hello-1", 2).await.status, Status::Destroyed);
    let destroyed = h.get("hello-1").await.unwrap();
    drop(h.store.hold(|key, value| {
        key == "receipts/3101" && String::from_utf8_lossy(value).contains("admitted")
    }));
    assert_eq!(comment(&h, 3101, 1, "sandcastle destroy").await, 202);
    assert_eq!(h.receipt("3101")["state"], "received");
    drop(h.store.hold(|key, value| {
        key == "replies/3102" && String::from_utf8_lossy(value).contains("status: destroyed")
    }));
    assert_eq!(comment(&h, 3102, 1, "sandcastle destroy").await, 202);
    assert_eq!(comment(&h, 3103, 1, "sandcastle destroy").await, 202);
    assert_eq!(yaml(&reply(&h, 1, 3103)), destroyed);
    assert_eq!(h.comments.on(REPO, 1).len(), 1, "the others not recorded");
    assert_eq!(h.seq("hello-1").await, 2, "no new seq");
    h.create("hello-1", json!({})).await.unwrap();
    assert_eq!(h.seq("hello-1").await, 3);

    h.restart();
    publish(&h).await;
    for id in [3101, 3102, 3103] {
        assert_eq!(yaml(&reply(&h, 1, id)), destroyed, "{id}");
        assert!(record(&h, id).ended);
    }
    assert_eq!(h.receipt("3101")["state"], "admitted");
    assert_eq!(h.seq("hello-1").await, 3, "no destroy admitted");
    assert_eq!(h.executor.starts().len(), 3);
    assert_eq!(journal(&h, "hello-1")["answered"], json!({}));
}
