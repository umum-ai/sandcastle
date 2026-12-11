//! Criterion 9: a run whose listed state cannot be read fails its step
//! `iac` naming the source, and no value of a shared state reaches
//! anything Sandcastle writes, a failed read included.

use sandcastle_core::staging::Status;
use serde_json::json;

use super::{DISTINCT, Shared, reading_harness, state};

#[tokio::test]
async fn read_state_run_failure() {
    let shared = Shared::new();
    shared.write("a.tfstate", &state(&[("greeting", json!(DISTINCT))], true));
    let a = shared.path("a.tfstate");
    let h = reading_harness(&[&a]);
    h.ready("demo", json!({})).await;

    // gone: the create fails at iac naming it, nothing applied
    shared.changing(|dir| std::fs::remove_file(dir.join("a.tfstate")).unwrap());
    let seq = h.create("next", json!({})).await.unwrap()["seq"]
        .as_u64()
        .unwrap();
    let failed = h.run("next", seq).await;
    assert_eq!(failed.status, Status::Failed);
    let error = failed.error.unwrap();
    assert_eq!(error.step, "iac");
    assert!(
        error
            .message
            .contains(&format!("the listed state {a} cannot be read")),
        "{}",
        error.message
    );
    assert_eq!(h.iac.applies.lock().unwrap().len(), 1);

    // no state: its bytes, holding the value, are named in no error
    shared.write(
        "a.tfstate",
        format!("{{\"version\": 3, \"x\": \"{DISTINCT}\"}}").as_bytes(),
    );
    let seq = h.destroy("demo").await.unwrap()["seq"].as_u64().unwrap();
    let failed = h.run("demo", seq).await;
    let error = failed.error.unwrap();
    assert_eq!(
        (failed.status, error.step.as_str()),
        (Status::Failed, "iac")
    );
    assert!(
        error.message.contains(&format!(
            "the listed state {a} cannot be read: it is not a state of format version 4"
        )),
        "{}",
        error.message
    );
    assert!(h.iac.destroys.lock().unwrap().is_empty());
    shared.write("a.tfstate", format!("not json {DISTINCT}").as_bytes());
    let seq = h.destroy("demo").await.unwrap()["seq"].as_u64().unwrap();
    let failed = h.run("demo", seq).await;
    assert!(
        failed
            .error
            .unwrap()
            .message
            .contains("it holds no JSON state")
    );

    // nothing Sandcastle wrote holds the value: records, events, receipts,
    // replies, bundles, kept outputs
    for (key, record) in h.store.dump() {
        let text = String::from_utf8_lossy(&record.value);
        assert!(!text.contains(DISTINCT), "{key}: {text}");
    }
}
