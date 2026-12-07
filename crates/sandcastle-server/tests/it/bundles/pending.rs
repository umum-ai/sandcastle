//! A bundle stays pending after a successful apply until it is recorded good.

use super::*;

/// Once the journal names a pending bundle, every later write of it names
/// that digest as pending or as good: an execution that dies at the output
/// write of its successful apply (held here) leaves the bundle to replay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_successful_apply_stays_pending_until_its_bundle_is_recorded_good() {
    let h = harness();
    h.create("demo", json!({})).await.unwrap();
    let lost = std::sync::Arc::new(std::sync::Mutex::new((None::<String>, Vec::new())));
    let seen = lost.clone();
    let release = h.store.hold(move |key, value| {
        if key == "journal/demo" {
            let j: Value = serde_json::from_slice(value).unwrap();
            let mut seen = seen.lock().unwrap();
            if let Some(digest) = j["pending"]["bundle"].as_str() {
                seen.0 = Some(digest.to_owned());
            } else if let Some(digest) = seen.0.clone()
                && j["good"] != json!(digest)
            {
                seen.1.push(j);
            }
        }
        String::from_utf8_lossy(value).contains("Apply complete!")
    });
    let converge = h.converge();
    let run = tokio::spawn(async move { converge.run("demo", 1).await });
    h.store.entered.notified().await;
    let j = journal(&h, "demo");
    let digest = lost.lock().unwrap().0.clone().unwrap();
    assert_eq!(j["pending"]["bundle"], json!(digest));
    release.send(()).unwrap();
    let result = run.await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let j = journal(&h, "demo");
    assert_eq!((&j["good"], &j["pending"]), (&json!(digest), &Value::Null));
    assert_eq!(lost.lock().unwrap().1, Vec::<Value>::new());
}
