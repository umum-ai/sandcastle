//! Criterion 6: a create or update reads the current config's sources and
//! records them in its new bundle; replay, destroy and expiry read their
//! bundle's sources again, with their values now.

use serde_json::json;

use super::{Shared, reading, state};
use crate::common::{Applied, Harness, TTL};

use super::outputs::read_now;

fn greeting(shared: &Shared, file: &str, value: &str) {
    shared.write(file, &state(&[("greeting", json!(value))], false));
}

/// The `read_state` of the bundle `applied` ran.
fn recorded(h: &Harness, applied: &Applied) -> Vec<String> {
    let digest = &applied.request.bundle;
    let dump = h.store.dump();
    let (_, record) = dump
        .iter()
        .find(|(k, _)| k.starts_with("bundles/") && k.ends_with(digest.as_str()))
        .expect("the bundle");
    let bundle: sandcastle_core::bundles::Bundle = serde_json::from_slice(&record.value).unwrap();
    bundle.read_state
}

fn last(runs: &std::sync::Mutex<Vec<Applied>>) -> Applied {
    runs.lock().unwrap().last().unwrap().clone()
}

#[tokio::test]
async fn read_state_bundles() {
    let shared = Shared::new();
    greeting(&shared, "a.tfstate", "a1");
    greeting(&shared, "b.tfstate", "b1");
    let (a, b) = (shared.path("a.tfstate"), shared.path("b.tfstate"));
    let mut h = Harness::new();
    h.list_states(&[&a, &b]);
    h.reconfigure(&reading(&[&a]));
    h.ready("demo", json!({})).await;
    let created = last(&h.iac.applies);
    read_now(&h, &created, &[&a]);
    assert_eq!(recorded(&h, &created), std::slice::from_ref(&a));

    // an update after config B: B's sources, recorded in its new bundle
    h.reconfigure(&reading(&[&b]));
    h.ready("demo", json!({"web": "feature"})).await;
    let updated = last(&h.iac.applies);
    read_now(&h, &updated, &[&b]);
    assert_eq!(recorded(&h, &updated), std::slice::from_ref(&b));

    // the replay of a dead apply under A reads A's source as it is now
    h.reconfigure(&reading(&[&a]));
    h.create("demo", json!({})).await.unwrap();
    h.crash_at("after-pending", "demo", 3).await;
    h.reconfigure(&reading(&[&b]));
    greeting(&shared, "a.tfstate", "a2");
    sandcastle_server::reconcile(&h.ops).await;
    let replayed = h.run("demo", 3).await;
    assert_eq!(replayed.status, sandcastle_core::staging::Status::Ready);
    let replay = last(&h.iac.applies);
    assert_eq!(recorded(&h, &replay), std::slice::from_ref(&a));
    read_now(&h, &replay, &[&a]);

    // the destroy reads each bundle's sources it runs, now
    greeting(&shared, "a.tfstate", "a3");
    h.destroyed("demo").await;
    let destroys = h.iac.destroys.lock().unwrap().clone();
    assert!(!destroys.is_empty());
    for destroy in &destroys {
        let sources = recorded(&h, destroy);
        let sources: Vec<_> = sources.iter().map(String::as_str).collect();
        read_now(&h, destroy, &sources);
    }

    // the expiry by the clock reads its bundle's, B's, as it is then
    h.ready("old", json!({})).await;
    greeting(&shared, "b.tfstate", "b4");
    h.advance(TTL + 1);
    sandcastle_server::reconcile(&h.ops).await;
    let seq = h.seq("old").await;
    let expired = h.run("old", seq).await;
    assert_eq!(expired.status, sandcastle_core::staging::Status::Destroyed);
    let expiry = last(&h.iac.destroys);
    assert_eq!(recorded(&h, &expiry), std::slice::from_ref(&b));
    read_now(&h, &expiry, &[&b]);
}
