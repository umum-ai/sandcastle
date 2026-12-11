//! Sandcastle's lock records on the state bucket through dead executions,
//! on `gcp` settings with no manual action: a destroy cancelled after it
//! began is restarted by a pass, which releases the dead execution's record
//! and ends `destroyed`, the image then removed by a later pass's remover;
//! a dead apply's record is released by its successor and no other
//! staging's record is touched; a record someone else holds ends the seq
//! `needs_attention`.

use sandcastle_core::{
    faults::Faults,
    staging::{Cause, Status},
};
use serde_json::{Value, json};

use crate::gcp_world::{
    AGENT, APPROVER, CONFIG, IMAGES, STATE, Stand, exchange, rest,
    walk::{approve, create, events, last_execution, pass, ready, restarted},
};

const NAME: &str = "first";
const LOCK: &str = "first/sandcastle.lock";

/// The JSON of the object `key` of the state bucket, and its generation.
fn record(stand: &Stand, key: &str) -> (u64, Value) {
    let (generation, bytes) = stand.google.object(STATE, key).expect(key);
    (generation, serde_json::from_slice(&bytes).unwrap())
}

/// The destroy's execution, stopped mid-destroy (its destroy logged, its
/// record held on the state bucket), is cancelled: a pass starts it again,
/// which releases that record, destroys and ends `destroyed`; a pass then
/// launches the remover, which removes the image.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_destroy_cancelled_midway_is_restarted_by_a_pass_and_ends_destroyed() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    let digest = ready(&stand, &serve, NAME, json!({})).await.builds["hello"]
        .digest
        .clone();

    let reached = stand.faults.arm("mid-destroy");
    let agent = exchange(&serve.router, AGENT).await;
    let path = format!("/v1/stagings/{NAME}");
    let (status, handle) = rest(&serve.router, "DELETE", &path, &agent, Value::Null).await;
    assert_eq!(status, 200, "{handle}");
    let seq = handle["seq"].as_u64().unwrap();
    reached.await.unwrap();
    let dead = last_execution(&stand);
    let logged = events(&serve, NAME, seq).await;
    assert!(
        logged.iter().any(|e| e["event"] == "destroy_bundle"),
        "{logged:#?}"
    );
    let (_, held) = record(&stand, LOCK);
    assert_eq!(held["Who"], json!(dead), "{held:#}");
    assert_eq!(stand.google.services.services().len(), 1);
    stand.cancel(&dead).await;

    let mut lines = pass(&stand).await;
    assert!(restarted(&lines, NAME, seq, &dead, 2), "{lines:#?}");
    let result = stand.finished().await.result.unwrap();
    assert_eq!(result.status, Status::Destroyed, "{result:?}");
    let released = (events(&serve, NAME, seq).await.into_iter())
        .find(|e| e["event"] == "lock_released")
        .expect("the dead execution's record was released");
    assert_eq!(
        (&released["holder"], &released["lock"]),
        (&json!(dead), &held["ID"])
    );
    let state = stand.google.names(STATE);
    assert!(state.iter().all(|n| !n.starts_with("first/")), "{state:?}");
    assert!(stand.google.services.services().is_empty());

    // the destroy may have ended before that pass judged the removal
    let owed = "removal is owed: launched the remover as execution ";
    if !lines.iter().any(|l| l.starts_with(owed)) {
        lines = pass(&stand).await;
    }
    assert!(lines.iter().any(|l| l.starts_with(owed)), "{lines:#?}");
    let removed = stand.removed().await.lines.unwrap();
    let image = format!("removed image {digest} (untagged {IMAGES}/build:");
    assert!(
        removed.iter().any(|l| l.starts_with(&image)),
        "{removed:#?}"
    );
    assert!(stand.google.artifacts.tags().is_empty());
}

/// The approved seq's execution, stopped right after taking its record, is
/// cancelled: its successor releases that record at its generation and
/// ends `ready`; another staging's record, held by an execution Cloud Run
/// does not know, is never touched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dead_executions_record_is_released_by_its_successor_and_no_other() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    let waiting = create(&stand, &serve, NAME, json!({})).await;
    let id = waiting.approval.unwrap().id;
    let other = json!({"ID": "0123456789abcdef", "Who": "converge-gone1",
        "Operation": "sandcastle", "Created": "2026-12-08T00:00:00Z"});
    let other = other.to_string();
    let at = stand
        .google
        .put(STATE, "second/sandcastle.lock", other.as_bytes(), Some(0));
    let other_generation = at.unwrap();

    let reached = stand.faults.arm("after-lock");
    let approver = exchange(&serve.router, APPROVER).await;
    let path = format!("/v1/approvals/{id}");
    let (status, body) = rest(&serve.router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    reached.await.unwrap();
    let dead = last_execution(&stand);
    let (generation, held) = record(&stand, LOCK);
    assert_eq!(held["Who"], json!(dead), "{held:#}");
    stand.cancel(&dead).await;

    let lines = pass(&stand).await;
    assert!(restarted(&lines, NAME, 1, &dead, 2), "{lines:#?}");
    let result = stand.finished().await.result.unwrap();
    assert_eq!(result.status, Status::Ready, "{result:?}");
    let released: Vec<Value> = (events(&serve, NAME, 1).await.into_iter())
        .filter(|e| e["event"] == "lock_released")
        .collect();
    let [released] = released.as_slice() else {
        panic!("{released:#?}")
    };
    assert_eq!(released["holder"], json!(dead));
    assert_eq!(released["lock"], held["ID"]);
    assert_eq!(released["generation"], json!(generation));
    assert_eq!(stand.google.object(STATE, LOCK), None);
    let (generation, bytes) = stand
        .google
        .object(STATE, "second/sandcastle.lock")
        .unwrap();
    assert_eq!((generation, bytes), (other_generation, other.into_bytes()));
}

/// A record someone else holds when the approved seq applies: the seq ends
/// `needs_attention` naming its id and holder, nothing applied, the record
/// left as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_record_someone_else_holds_ends_the_seq_needing_attention() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    let waiting = create(&stand, &serve, NAME, json!({})).await;
    let id = waiting.approval.unwrap().id;
    let foreign = json!({"ID": "feedfacecafebeef", "Who": "alice@laptop",
        "Operation": "OperationTypeApply"});
    let at = stand
        .google
        .put(STATE, LOCK, foreign.to_string().as_bytes(), Some(0));
    let generation = at.unwrap();

    let (_, result) = approve(&stand, &serve, &id).await;
    assert_eq!(result.status, Status::NeedsAttention, "{result:?}");
    let attention = result.attention.unwrap();
    assert_eq!(attention.cause, Cause::Lock);
    let lock = attention.lock.unwrap();
    assert_eq!(
        (lock.id.as_str(), lock.holder.as_str()),
        ("feedfacecafebeef", "alice@laptop")
    );
    assert!(stand.tofu.applies.lock().unwrap().is_empty());
    assert_eq!(record(&stand, LOCK), (generation, foreign));
}
