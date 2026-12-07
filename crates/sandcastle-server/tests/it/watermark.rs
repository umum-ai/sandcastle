//! The journal's watermark (PRD §7.4, criterion 9) on the real router and
//! core: signed deliveries of comments with a chosen `created_at`, REST as
//! the CLI sends it, the in-memory Store, the clock the test moves. A
//! command issued before the newest admitted one for its staging ends
//! superseded, allocating no seq: of an older second on any surface, or of
//! the same second a comment whose id is below the greatest one admitted
//! in it. A comment's `issued_at` is its `created_at`, through recovery
//! too, and the decision is made in the journal's conditional write.

use crate::common;

use std::time::Duration;

use axum::{body::Body, http::Request};
use common::{Harness, TOKEN, comment_event, deliver_to};
use sandcastle_core::{replies::marker, staging::rfc3339};
use serde_json::{Value, json};

const REPO: &str = "demo/hello";
const NAME: &str = "hello-1";

/// Delivers comment `id` with `body` on issue 1, created `at`.
async fn comment(h: &Harness, id: u64, body: &str, at: Duration) -> u16 {
    deliver_to(h.router.clone(), &comment_event(id, REPO, 1, body, at)).await
}

/// `POST /v1/stagings` of [`NAME`] as the CLI sends it: its seq.
async fn cli_create(h: &Harness) -> u64 {
    let request = Request::post("/v1/stagings")
        .header("authorization", format!("Bearer {}", *TOKEN))
        .header("sandcastle-surface", "cli")
        .header("content-type", "application/json")
        .body(Body::from(json!({"name": NAME}).to_string()))
        .unwrap();
    let (status, body) = h.send(request).await;
    let handle: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(status, 200, "{body}");
    let id = handle["request_id"].as_str().unwrap();
    assert_eq!(h.receipt(id)["surface"], "cli");
    handle["seq"].as_u64().unwrap()
}

/// The staging's journal record, as JSON.
fn journal(h: &Harness) -> Value {
    let record = &h.store.dump()[&format!("journal/{NAME}")];
    serde_json::from_slice(&record.value).unwrap()
}

/// The body of the one reply to comment `id`.
fn reply(h: &Harness, id: u64) -> String {
    let marker = marker(&id.to_string());
    let all = h.comments.on(REPO, 1);
    let replies: Vec<_> = all.iter().filter(|c| c.body.ends_with(&marker)).collect();
    let [reply] = replies.as_slice() else {
        panic!("{all:#?}")
    };
    reply.body.clone()
}

/// Comment `id` was answered superseded by `seq`: its receipt's state and
/// answer, no seq of its own in the journal, its reply saying so.
fn superseded(h: &Harness, id: u64, seq: u64) {
    let receipt = h.receipt(&id.to_string());
    assert_eq!(receipt["state"], "superseded", "{receipt}");
    assert_eq!(receipt["answer"]["refusal"]["code"], "superseded");
    let journal = journal(h);
    let receipts = journal["receipts"].as_object().unwrap();
    assert!(
        !receipts
            .values()
            .any(|r| r.as_str() == Some(&id.to_string())),
        "{journal}"
    );
    let body = reply(h, id);
    assert!(body.contains("(`superseded`)"), "{body}");
    assert!(body.contains(&format!("seq {seq} supersedes it")), "{body}");
}

fn watermark(second: Duration, comment: Option<u64>) -> Value {
    json!({"second": second.as_secs(), "comment": comment})
}

#[tokio::test]
async fn comments_of_one_second_are_ordered_by_id_and_a_cli_command_between_keeps_the_kept_id() {
    let h = Harness::new();
    let s = h.now();
    assert_eq!(comment(&h, 200, "sandcastle create", s).await, 202);
    assert_eq!(h.receipt("200")["state"], "admitted");
    assert_eq!(cli_create(&h).await, 2);
    assert_eq!(journal(&h)["watermark"], watermark(s, Some(200)));

    // the lower id of the same second, delivered after: stale, no seq
    assert_eq!(comment(&h, 199, "sandcastle create", s).await, 202);
    superseded(&h, 199, 2);
    let journal = journal(&h);
    assert_eq!(
        (&journal["result"]["seq"], &journal["op"]),
        (&json!(2), &json!("up"))
    );
    assert_eq!(h.receipt("199")["issued_at"], rfc3339(s));

    // a higher id of that second is the newest
    assert_eq!(comment(&h, 201, "sandcastle create", s).await, 202);
    assert_eq!(h.receipt("201")["answer"]["handle"]["seq"], 3);
    assert_eq!(self::journal(&h)["watermark"], watermark(s, Some(201)));
}

#[tokio::test]
async fn the_same_second_across_surfaces_is_not_stale_and_an_older_second_is() {
    let h = Harness::new();
    let s = h.now();
    assert_eq!(cli_create(&h).await, 1);
    assert_eq!(journal(&h)["watermark"], watermark(s, None));
    assert_eq!(comment(&h, 100, "sandcastle create", s).await, 202);
    assert_eq!(h.receipt("100")["answer"]["handle"]["seq"], 2);
    assert_eq!(cli_create(&h).await, 3);
    assert_eq!(journal(&h)["watermark"], watermark(s, Some(100)));

    // a newer second resets the comment id; a comment of the older second,
    // its id however high, is stale
    h.advance(1);
    assert_eq!(cli_create(&h).await, 4);
    assert_eq!(journal(&h)["watermark"], watermark(h.now(), None));
    assert_eq!(comment(&h, 101, "sandcastle create", s).await, 202);
    superseded(&h, 101, 4);
    assert_eq!(comment(&h, 102, "sandcastle destroy", s).await, 202);
    superseded(&h, 102, 4);
    assert_eq!(journal(&h)["result"]["seq"], 4);
}

#[tokio::test]
async fn an_older_destroy_and_its_replay_stay_superseded_and_the_newer_create_survives() {
    let h = Harness::new();
    let older = h.now();
    h.advance(10);
    assert_eq!(comment(&h, 301, "sandcastle create", h.now()).await, 202);
    assert_eq!(
        h.run(NAME, 1).await.status,
        sandcastle_core::staging::Status::Ready
    );
    let before = h.get(NAME).await.unwrap();

    let event = comment_event(300, REPO, 1, "sandcastle destroy", older);
    assert_eq!(deliver_to(h.router.clone(), &event).await, 202);
    superseded(&h, 300, 1);
    assert_eq!(h.get(NAME).await.unwrap(), before);

    // the create's reply moved on to its end; then the same delivery
    // replayed, and a pass: nothing moves
    h.ops.publish().await;
    let stored = h.store.dump();
    assert_eq!(deliver_to(h.router.clone(), &event).await, 204);
    h.ops.publish().await;
    assert_eq!(h.store.dump(), stored);
    superseded(&h, 300, 1);
    assert_eq!(h.get(NAME).await.unwrap(), before);
    assert_eq!(before["composition"]["hello"]["requested"], "main");
    assert_eq!(h.executor.starts(), [(NAME.into(), 1)]);
}

#[tokio::test]
async fn a_comments_issued_at_survives_recovery_from_its_reply_record() {
    let mut h = Harness::new();
    let s = h.now();
    let reached = h.faults.arm("after-reply-record");
    tokio::select! {
        biased;
        _ = reached => {}
        status = comment(&h, 500, "sandcastle create", s) => panic!("{status}"),
    }
    assert!(!h.store.dump().contains_key("receipts/500"));
    h.restart();
    h.advance(100);
    assert_eq!(cli_create(&h).await, 1);

    // admitted by the pass at the comment's time, not the pass's: stale
    h.ops.publish().await;
    assert_eq!(h.receipt("500")["issued_at"], rfc3339(s));
    superseded(&h, 500, 1);
    let record = sandcastle_core::replies::read(&*h.store, "500").unwrap();
    assert_eq!(record.unwrap().1.issued_at, rfc3339(s));
    assert_eq!(journal(&h)["result"]["seq"], 1);
}

/// A comment that read the journal before a newer command's admission is
/// decided again in its conditional write, which finds the newer one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn staleness_is_decided_in_the_journals_conditional_write() {
    let h = Harness::new();
    let s = h.now();
    let key = format!("journal/{NAME}");
    let release = h.store.hold(move |k, _| k == key);
    let delivery = tokio::spawn({
        let (router, event) = (
            h.router.clone(),
            comment_event(600, REPO, 1, "sandcastle create", s),
        );
        async move { deliver_to(router, &event).await }
    });
    h.store.entered.notified().await;
    h.advance(1);
    assert_eq!(cli_create(&h).await, 1);
    release.send(()).unwrap();
    assert_eq!(delivery.await.unwrap(), 202);
    superseded(&h, 600, 1);
    assert_eq!(journal(&h)["watermark"], watermark(h.now(), None));
}
