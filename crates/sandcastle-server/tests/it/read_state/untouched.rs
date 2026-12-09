//! Criterion 8: throughout create, update, the replay of a dead apply,
//! destroy and expiry, nothing reaches a listed state or its lock: the
//! runner's inputs and the backend it composes name only the staging's own
//! state, and afterwards every listed state and lock is byte for byte as it
//! was, no lock made, with the lock present and absent.

use serde_json::json;

use super::{Shared, chmod, reading_harness, state};
use crate::common::TTL;

use super::outputs::composed_names_only_own_state;

async fn untouched_with(lock: bool) {
    let shared = Shared::new();
    shared.write("a.tfstate", &state(&[("greeting", json!("a"))], false));
    shared.write("b.tfstate", &state(&[("greeting", json!("b"))], true));
    if lock {
        let held = shared.dir().join(".a.tfstate.lock.info");
        shared.changing(|_| std::fs::write(&held, r#"{"ID":"someone-else"}"#).unwrap());
        chmod(&held, 0o444);
    }
    let (a, b) = (shared.path("a.tfstate"), shared.path("b.tfstate"));
    let before = shared.snapshot();
    let h = reading_harness(&[&a, &b]);
    h.ready("demo", json!({})).await;
    h.ready("demo", json!({"web": "feature"})).await;
    h.create("demo", json!({})).await.unwrap();
    h.crash_at("after-pending", "demo", 3).await;
    sandcastle_server::reconcile(&h.ops).await;
    h.run("demo", 3).await;
    h.destroyed("demo").await;
    h.ready("old", json!({})).await;
    h.advance(TTL + 1);
    sandcastle_server::reconcile(&h.ops).await;
    let seq = h.seq("old").await;
    h.run("old", seq).await;
    assert_eq!(shared.snapshot(), before);

    let applies = h.iac.applies.lock().unwrap().clone();
    let destroys = h.iac.destroys.lock().unwrap().clone();
    assert_eq!((applies.len(), destroys.len()), (4, 2));
    for run in applies.iter().chain(&destroys) {
        let given = format!("{:?}", run.request);
        assert!(!given.contains(&a) && !given.contains(&b), "{given}");
        composed_names_only_own_state(&h, &run.request, &[&a, &b]).await;
    }
    assert_eq!(shared.snapshot(), before);
}

#[tokio::test]
async fn read_state_untouched() {
    untouched_with(false).await;
    untouched_with(true).await;
}
