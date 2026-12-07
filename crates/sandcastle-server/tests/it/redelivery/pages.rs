//! What a pass redelivers from the log's pages and days: a `guid` whose
//! success is on another page than its failure is not redelivered, one
//! still failed is, an entry older than three days never is; and an old
//! create redelivered after a newer one was admitted is superseded.

use std::time::Duration;

use super::*;

/// Enough deliveries that GitHub's page of 100 splits the log.
const FILLERS: usize = 100;

#[tokio::test]
async fn a_pass_reads_every_page_of_three_days_and_redelivers_only_the_still_failed() {
    let s = Stand::new().await;
    s.comment("sandcastle create old-one hello=main").await;
    let [expired] = s.log(1).await.try_into().unwrap();
    s.h.clock
        .advance(Duration::from_hours(72) + Duration::from_mins(1));
    let healed = s.comment("sandcastle create healed hello=main").await;
    let failed = s.comment("sandcastle create failed hello=main").await;
    let log = s.log(3).await;
    let by_comment = |id: u64| log.iter().find(|e| e["comment_id"] == id).unwrap().clone();
    let (healed_entry, failed_entry) = (by_comment(healed), by_comment(failed));

    s.up().await;
    for n in 0..FILLERS {
        s.comment(&format!("a note {n}")).await;
    }
    s.log(3 + FILLERS).await;
    let path = format!("/_stand/hook-deliveries/{}/redeliver", healed_entry["id"]);
    let request = Request::post(path.as_str())
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::empty())
        .unwrap();
    let redelivered = s.fake.clone().oneshot(request).await.unwrap();
    assert_eq!(redelivered.status(), StatusCode::ACCEPTED);
    let guid = &healed_entry["guid"];
    let log = s
        .log_when(|log| of(log, guid).iter().any(|e| e["status"] == "OK"))
        .await;
    // newest first: the success on the first page of 100, the failures on the second
    let at = |entry: &Value| log.iter().position(|e| e["id"] == entry["id"]).unwrap();
    assert!(
        at(of(&log, guid)[0]) < 100 && at(&healed_entry) >= 100,
        "{log:#?}"
    );
    assert!(at(&failed_entry) >= 100);

    let still = failed_entry["guid"].as_str().unwrap();
    let line = format!("redelivered GitHub's delivery {still}");
    assert_eq!(s.reconcile().await, [line]);
    let log = s
        .log_when(|log| of(log, &failed_entry["guid"]).len() == 2)
        .await;
    assert_eq!(of(&log, &expired["guid"]).len(), 1, "never redelivered");
    assert_eq!(of(&log, guid).len(), 2, "redelivered by the stand only");
    s.log_when(|log| of(log, &failed_entry["guid"])[0]["status"] == "OK")
        .await;
    admitted_once(&s, "failed", "main", failed);
    admitted_once(&s, "healed", "main", healed);
    assert!(
        s.ops.get("old-one").is_err(),
        "the expired create was never admitted"
    );
}

/// Criterion 4: an old create whose delivery failed, redelivered after a
/// newer create of the same staging was admitted, is answered superseded:
/// no seq for it, and the staging keeps the newer composition.
#[tokio::test]
async fn an_old_create_redelivered_after_a_newer_one_is_superseded() {
    let mut s = Stand::new().await;
    let old = s.comment("sandcastle create hello-1 hello=feature").await;
    s.log(1).await;
    s.h.clock.advance(Duration::from_mins(1));
    s.up().await;
    s.comment("sandcastle create hello-1 hello=main").await;
    assert_eq!(
        s.answered(2).await,
        [StatusCode::ACCEPTED, StatusCode::NO_CONTENT]
    );
    assert_eq!(s.reconcile().await.len(), 1);
    // the old one's answer and its reply's delivery
    assert_eq!(
        s.answered(2).await,
        [StatusCode::ACCEPTED, StatusCode::NO_CONTENT]
    );
    let receipt = s.h.receipt(&old.to_string());
    assert_eq!(receipt["state"], "superseded", "{receipt}");
    let block = s.staging("hello-1");
    assert_eq!(block.seq, 1, "{block:?}");
    assert_eq!(block.composition["hello"].requested, "main");
    let reply = s.reply(old).await;
    assert!(reply.contains("(`superseded`)"), "{reply}");
}
