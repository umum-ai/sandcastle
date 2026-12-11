//! Slots: a reservation of an admission in flight is admitted once and
//! freed by nothing else; one nothing holds is returned.

use super::*;

#[tokio::test]
async fn a_create_stopped_after_its_reservation_is_admitted_once_on_the_slot_it_reserved() {
    let mut h = Harness::new();
    let reached = h.faults.arm("after-reservation");
    tokio::select! {
        biased;
        _ = reached => {}
        r = h.create_with("r-1", "demo", json!({})) => panic!("{r:?}"),
    }
    assert_eq!(slots(&h), ["demo"]);
    assert!(!h.store.dump().contains_key("journal/demo"));
    h.restart();
    pass(&h).await;
    assert_eq!(h.receipt("r-1")["state"], "admitted");
    assert_eq!(slots(&h), ["demo"]);
    assert_eq!(h.executor.starts(), [("demo".into(), 1)]);
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
}

#[tokio::test]
async fn a_reservation_nothing_holds_is_returned_and_one_in_flight_is_not() {
    let mut h = Harness::new();
    h.ready("aa", json!({})).await;
    h.ready("bb", json!({})).await;
    h.github
        .set_branch("demo/hello", "topic", &sha("hello-topic"));
    let reached = h.faults.arm("after-reservation");
    tokio::select! {
        biased;
        _ = reached => {}
        r = h.create_with("r-cc", "cc", json!({"hello": "topic"})) => panic!("{r:?}"),
    }
    // cc's admission is in flight: its slot is not given to dd
    let refused = h.create("dd", json!({})).await.unwrap_err();
    assert!(refused.starts_with("staging_limit: "), "{refused}");
    // cc's ref is gone when it is resumed: refused, its reservation is free
    h.github.remove_branch("demo/hello", "topic");
    h.restart();
    pass(&h).await;
    assert_eq!(h.receipt("r-cc")["state"], "rejected");
    assert_eq!(slots(&h), ["aa", "bb"]);
    assert_eq!(h.create("dd", json!({})).await.unwrap()["seq"], 1);
    assert_eq!(slots(&h), ["aa", "bb", "dd"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_create_and_another_process_s_pass_meeting_on_its_receipt_admit_it_once() {
    let h = Harness::new();
    // serve's create has reserved its slot and is held at its journal's write
    let release = h.store.hold(|key, _| key == "journal/demo");
    let arguments = json!({"name": "demo", "request_id": "r-1"});
    let create = tokio::spawn(call(h.router.clone(), "create_staging", arguments));
    h.store.entered.notified().await;
    // `sandcastle reconcile` resumes the same receipt meanwhile
    sandcastle_server::reconcile(&h.new_ops()).await;
    release.send(()).unwrap();
    let handle = create.await.unwrap().unwrap();
    assert_eq!(
        (handle["seq"].clone(), handle["request_id"].clone()),
        (json!(1), json!("r-1"))
    );
    assert_eq!(block(h.get("demo").await.unwrap()).seq, 1);
    assert_eq!(h.executor.starts(), [("demo".into(), 1)]);
    assert_eq!(slots(&h), ["demo"]);
    assert_eq!(recovery(&h, "demo", 1).await, ["start 1"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_process_s_pass_never_decides_or_frees_an_admission_in_flight() {
    let h = Harness::new();
    h.ready("aa", json!({})).await;
    h.ready("bb", json!({})).await;
    h.github
        .set_branch("demo/hello", "topic", &sha("hello-topic"));
    // serve's create of cc has resolved its ref and reserved the last slot,
    // and is held at its journal's write
    let release = h.store.hold(|key, _| key == "journal/cc");
    let arguments = json!({"name": "cc", "request_id": "r-cc", "overrides": {"hello": "topic"}});
    let create = tokio::spawn(call(h.router.clone(), "create_staging", arguments));
    h.store.entered.notified().await;
    // the ref is gone when `sandcastle reconcile` meets the receipt
    h.github.remove_branch("demo/hello", "topic");
    sandcastle_server::reconcile(&h.new_ops()).await;
    assert_eq!(h.receipt("r-cc")["state"], "received");
    assert_eq!(slots(&h), ["aa", "bb", "cc"]);
    let refused = h.create("dd", json!({})).await.unwrap_err();
    assert!(refused.starts_with("staging_limit: "), "{refused}");
    release.send(()).unwrap();
    let handle = create.await.unwrap().unwrap();
    assert_eq!(
        (handle["seq"].clone(), handle["request_id"].clone()),
        (json!(1), json!("r-cc"))
    );
    assert_eq!(h.receipt("r-cc")["state"], "admitted");
    let cc = h
        .executor
        .starts()
        .iter()
        .filter(|(n, _)| n == "cc")
        .count();
    assert_eq!(cc, 1);
    assert_eq!(slots(&h), ["aa", "bb", "cc"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_request_for_the_same_name_never_frees_the_slot_of_the_first_in_flight() {
    let h = Harness::new();
    h.ready("aa", json!({})).await;
    h.ready("bb", json!({})).await;
    h.github
        .set_branch("demo/hello", "topic", &sha("hello-topic"));
    // request A's create of cc has reserved the last slot and is held at its
    // journal's write
    let release = h.store.hold(|key, _| key == "journal/cc");
    let arguments = json!({"name": "cc", "request_id": "r-a"});
    let create = tokio::spawn(call(h.router.clone(), "create_staging", arguments));
    h.store.entered.notified().await;
    // request B for cc shares the slot; its journal write never lands
    drop(h.store.hold(|key, _| key == "journal/cc"));
    let b = h
        .create_with("r-b", "cc", json!({"hello": "topic"}))
        .await
        .unwrap_err();
    assert!(b.starts_with("internal: "), "{b}");
    assert_eq!(h.receipt("r-b")["state"], "received");
    // B's ref is gone when the pass resumes it: refused, A keeps the slot
    h.github.remove_branch("demo/hello", "topic");
    pass(&h).await;
    assert_eq!(h.receipt("r-b")["state"], "rejected");
    assert_eq!(slots(&h), ["aa", "bb", "cc"]);
    let refused = h.create("dd", json!({})).await.unwrap_err();
    assert!(refused.starts_with("staging_limit: "), "{refused}");
    release.send(()).unwrap();
    let handle = create.await.unwrap().unwrap();
    assert_eq!(
        (handle["seq"].clone(), handle["request_id"].clone()),
        (json!(1), json!("r-a"))
    );
    let cc = h
        .executor
        .starts()
        .iter()
        .filter(|(n, _)| n == "cc")
        .count();
    assert_eq!(cc, 1);
    assert_eq!(slots(&h), ["aa", "bb", "cc"]);
}
