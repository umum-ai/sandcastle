//! A receipt whose answer is written late (PRD §7.4): a newer seq admitted
//! while the older one's answer waits for the Store still ends that receipt
//! superseded, whether the waiting write lands or is lost.

use crate::common;

use common::{Harness, call};
use sandcastle_core::receipts::{self, State};
use serde_json::{Value, json};

fn handle(name: &str, seq: u64, id: &str) -> Value {
    json!({"name": name, "seq": seq, "request_id": id})
}

/// Seq 1's receipt write waits while seq 2 is admitted; then it lands
/// (`lands`) or is discarded with its `serve`.
async fn a_receipt_written_after_its_supersession_ends_superseded(lands: bool) {
    let mut h = Harness::new();
    let held = h.store.hold(|key, value| {
        key == "receipts/r-1" && String::from_utf8_lossy(value).contains("admitted")
    });
    let arguments = json!({"name": "demo", "request_id": "r-1"});
    let request = tokio::spawn(call(h.router.clone(), "create_staging", arguments));
    h.store.entered.notified().await;
    let second = h
        .create_with("r-2", "demo", json!({"web": "feature"}))
        .await;
    assert_eq!(second, Ok(handle("demo", 2, "r-2")));
    let first = request_end(&mut h, held, request, lands).await;
    h.serve_background();
    h.clock.until_sleeping(1).await;
    h.tick().await;

    let state = |id| receipts::read(&*h.store, id).unwrap().unwrap().1.state;
    assert_eq!(
        (state("r-1"), state("r-2")),
        (State::Superseded, State::Admitted)
    );
    if let Some(first) = first {
        assert_eq!(first, Ok(handle("demo", 1, "r-1")));
    }
    let retry = h.create_with("r-1", "demo", json!({})).await;
    assert_eq!(retry, Ok(handle("demo", 1, "r-1")));
    assert_eq!(state("r-1"), State::Superseded);
    assert_eq!(h.executor.starts(), [("demo".into(), 2)]);
}

/// Lets the held write land and returns the request's answer, or drops it
/// with its `serve` and returns none.
async fn request_end(
    h: &mut Harness,
    held: std::sync::mpsc::Sender<()>,
    request: tokio::task::JoinHandle<Result<Value, String>>,
    lands: bool,
) -> Option<Result<Value, String>> {
    if lands {
        held.send(()).unwrap();
        return Some(request.await.unwrap());
    }
    drop(held);
    let lost = request.await.unwrap().unwrap_err();
    assert!(lost.starts_with("internal: "), "{lost}");
    h.restart();
    None
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_receipt_whose_late_write_lands_after_its_supersession_ends_superseded() {
    a_receipt_written_after_its_supersession_ends_superseded(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_receipt_whose_late_write_is_lost_after_its_supersession_ends_superseded() {
    a_receipt_written_after_its_supersession_ends_superseded(false).await;
}

/// Seq 1's receipt is admitted; seq 2's admission commits its journal and
/// loses its write of seq 1's supersession with its `serve`: the next
/// reconciler pass ends seq 1's receipt superseded from the journal.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_admitted_receipt_whose_supersession_write_is_lost_ends_superseded() {
    let mut h = Harness::new();
    let first = h.create_with("r-1", "demo", json!({})).await;
    assert_eq!(first, Ok(handle("demo", 1, "r-1")));
    let held = h.store.hold(|key, value| {
        key == "receipts/r-1" && String::from_utf8_lossy(value).contains("superseded")
    });
    let arguments = json!({"name": "demo", "request_id": "r-2", "overrides": {"web": "feature"}});
    let request = tokio::spawn(call(h.router.clone(), "create_staging", arguments));
    h.store.entered.notified().await;
    drop(held);
    let lost = request.await.unwrap().unwrap_err();
    assert!(lost.starts_with("internal: "), "{lost}");
    h.restart();
    h.serve_background();
    h.clock.until_sleeping(1).await;
    h.tick().await;

    let state = |id| receipts::read(&*h.store, id).unwrap().unwrap().1.state;
    assert_eq!(
        (state("r-1"), state("r-2")),
        (State::Superseded, State::Admitted)
    );
    let retry = h.create_with("r-1", "demo", json!({})).await;
    assert_eq!(retry, Ok(handle("demo", 1, "r-1")));
    let retry = h
        .create_with("r-2", "demo", json!({"web": "feature"}))
        .await;
    assert_eq!(retry, Ok(handle("demo", 2, "r-2")));
}
