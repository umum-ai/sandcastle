//! Criterion 7: on the local adapter each read judges the resolved source,
//! its directory and an existing lock again: one made writable, or aliasing
//! the stagings' state, after the approval is refused with a named error
//! before any change.

use std::path::Path;

use sandcastle_core::staging::{ResultBlock, Status};
use serde_json::json;

use super::{Shared, chmod, reading_harness, state};
use crate::common::Harness;

/// Asserts `result` failed its step `iac` naming `source` and `why`.
fn refused(result: &ResultBlock, source: &str, why: &str) {
    assert_eq!(result.status, Status::Failed, "{result:?}");
    let error = result.error.as_ref().unwrap();
    assert_eq!(error.step, "iac", "{error:?}");
    let named = format!("the listed state {source} cannot be read: refused: {source} {why}");
    assert!(error.message.contains(&named), "{}", error.message);
}

/// A create of `name` run to its end.
async fn created(h: &Harness, name: &str) -> ResultBlock {
    let seq = h.create(name, json!({})).await.unwrap()["seq"]
        .as_u64()
        .unwrap();
    h.run(name, seq).await
}

#[tokio::test]
async fn read_state_rejudged() {
    let shared = Shared::new();
    shared.write("a.tfstate", &state(&[("greeting", json!("hi"))], false));
    let link = shared.path("link.tfstate");
    shared.changing(|dir| {
        std::os::unix::fs::symlink(dir.join("a.tfstate"), dir.join("link.tfstate")).unwrap();
    });
    let h = reading_harness(&[&link]);
    h.ready("demo", json!({})).await;
    let applies = h.iac.applies.lock().unwrap().len();

    // the target made writable: every run refuses it, the destroy too
    let target = shared.path("a.tfstate");
    chmod(Path::new(&target), 0o644);
    let writable = "overlaps what a run could write: the state file";
    refused(&created(&h, "next").await, &link, writable);
    let seq = h.destroy("demo").await.unwrap()["seq"].as_u64().unwrap();
    refused(&h.run("demo", seq).await, &link, writable);
    chmod(Path::new(&target), 0o444);

    // an existing lock writable by mode
    let lock = shared.dir().join(".a.tfstate.lock.info");
    shared.changing(|_| std::fs::write(&lock, "{}").unwrap());
    refused(
        &created(&h, "next").await,
        &link,
        "overlaps what a run could write: its lock",
    );
    shared.changing(|_| std::fs::remove_file(&lock).unwrap());

    // the link now aliasing the stagings' state
    let own = h.iac.state_dir.join("demo.tfstate");
    shared.changing(|dir| {
        std::fs::remove_file(dir.join("link.tfstate")).unwrap();
        std::os::unix::fs::symlink(&own, dir.join("link.tfstate")).unwrap();
    });
    refused(
        &created(&h, "next").await,
        &link,
        "aliases into the stagings' own state",
    );
    assert_eq!(h.iac.applies.lock().unwrap().len(), applies);
    assert!(h.iac.destroys.lock().unwrap().is_empty());
}
