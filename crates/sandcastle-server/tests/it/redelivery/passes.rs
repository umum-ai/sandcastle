//! One redelivery per failed `guid` per pass, and the admission once after
//! recovery, by `sandcastle reconcile` and by `serve`'s loop.

use sandcastle_core::store::Store;

use super::*;

/// With `serve` unreachable, each pass asks once for the `guid`'s newest
/// failed entry, never once per failed entry; once `serve` is back, the
/// next pass's redelivery is admitted with its composition, once, and the
/// pass after asks for nothing.
#[tokio::test]
async fn reconcile_redelivers_a_failed_guid_once_per_pass_and_it_is_admitted_once() {
    let mut s = Stand::new().await;
    let id = s.comment("sandcastle create hello-1 hello=feature").await;
    let [first] = s.log(1).await.try_into().unwrap();
    assert_eq!(first["status"], "failed to connect to host");
    let guid = first["guid"].clone();
    let line = format!("redelivered GitHub's delivery {}", guid.as_str().unwrap());

    for n in 2..=3 {
        assert_eq!(s.reconcile().await, std::slice::from_ref(&line));
        let log = s.log(n).await;
        let again = of(&log, &guid);
        assert_eq!(again.len(), n, "{log:#?}");
        assert_eq!(again[0]["redelivery"], true);
        assert_eq!(again[0]["status"], "failed to connect to host");
    }

    s.up().await;
    assert_eq!(s.reconcile().await, [line]);
    // the redelivery's answer, and the reply's own delivery
    assert_eq!(
        s.answered(2).await,
        [StatusCode::ACCEPTED, StatusCode::NO_CONTENT]
    );
    let log = s
        .log_when(|log| of(log, &guid).iter().any(|e| e["status"] == "OK"))
        .await;
    let attempts = of(&log, &guid);
    assert_eq!(attempts.len(), 4, "{log:#?}");
    assert_eq!(
        (&attempts[0]["status_code"], &attempts[0]["redelivery"]),
        (&json!(202), &json!(true))
    );
    admitted_once(&s, "hello-1", "feature", id);
    let reply = s.reply(id).await;
    assert!(reply.contains("seq: 1"), "{reply}");
    assert!(reply.contains("requested: feature"), "{reply}");

    assert_eq!(s.reconcile().await, [] as [String; 0]);
    assert_eq!(of(&s.log(5).await, &guid).len(), 4);
    assert_eq!(s.staging("hello-1").seq, 1);
}

/// A create posted while the fake GitHub fails its API reads is answered
/// 502 (`github_unavailable`), a failed delivery; once the reads are back,
/// `serve`'s loop redelivers it at its next pass and it is admitted once.
#[tokio::test]
async fn serves_loop_redelivers_a_delivery_that_failed_on_githubs_reads() {
    let mut s = Stand::new().await;
    s.up().await;
    s.refuse_reads(true).await;
    let id = s.comment("sandcastle create hello-1 hello=feature").await;
    assert_eq!(s.answered(1).await, [StatusCode::BAD_GATEWAY]);
    let [first] = s.log(1).await.try_into().unwrap();
    assert_eq!(first["status"], "Invalid HTTP Response: 502");
    assert_eq!(s.h.store.list("receipts/").unwrap(), [] as [String; 0]);

    s.refuse_reads(false).await;
    let background = tokio::spawn({
        let ops = s.ops.clone();
        async move { ops.background().await }
    });
    assert_eq!(
        s.answered(2).await,
        [StatusCode::ACCEPTED, StatusCode::NO_CONTENT]
    );
    background.abort();
    let log = s.log(3).await;
    let attempts = of(&log, &first["guid"]);
    assert_eq!(attempts.len(), 2, "{log:#?}");
    assert_eq!(
        (&attempts[0]["status"], &attempts[0]["redelivery"]),
        (&json!("OK"), &json!(true))
    );
    admitted_once(&s, "hello-1", "feature", id);
    let reply = s.reply(id).await;
    assert!(reply.contains("requested: feature"), "{reply}");
}
