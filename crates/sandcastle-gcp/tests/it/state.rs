//! The lock record on the state bucket, against the storage double: beside
//! the native lock's object, taken only while absent, released only at the
//! generation read, and another writer's record read whatever its shape.

use std::{sync::Arc, time::Duration};

use sandcastle_core::{
    clock::ManualClock,
    providers::{StateBackend, Took},
    staging::rfc3339,
};
use sandcastle_gcp::{
    credentials::Credentials,
    double::Google,
    state::{GcsState, lock_key},
    storage::GcsStore,
};

async fn state(google: &Arc<Google>) -> GcsState {
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    let credentials = Arc::new(Credentials::metadata(&base, clock.clone()));
    GcsState {
        objects: Arc::new(GcsStore::new(&base, "state", credentials)),
        clock,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_record_is_taken_when_absent_held_when_present_and_released_at_its_generation() {
    let google = Arc::new(Google::default());
    let state = state(&google).await;
    assert_eq!(lock_key("demo"), "demo/sandcastle.lock");
    assert_eq!(state.lock("demo").await.unwrap(), None);
    let Took::Mine(mine) = state.take("demo", "exec-1").await.unwrap() else {
        panic!("taken")
    };
    assert!(
        mine.id.len() == 16 && mine.id.bytes().all(|b| b.is_ascii_hexdigit()),
        "{}",
        mine.id
    );
    assert_eq!(state.lock("demo").await.unwrap(), Some(mine.clone()));
    // the native lock info's shape, beside the native lock
    let (generation, bytes) = google.object("state", "demo/sandcastle.lock").unwrap();
    assert_eq!(generation, mine.generation);
    let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        record,
        serde_json::json!({"ID": mine.id, "Who": "exec-1", "Operation": "sandcastle",
            "Created": rfc3339(Duration::from_hours(1))})
    );
    // a record found is not overwritten
    assert_eq!(
        state.take("demo", "exec-2").await.unwrap(),
        Took::Held(mine.clone())
    );
    // rewritten with the same bytes: a new generation, the old one releases nothing
    let again = google
        .put("state", "demo/sandcastle.lock", &bytes, Some(generation))
        .unwrap();
    assert!(!state.release("demo", mine.generation).await.unwrap());
    assert!(state.release("demo", again).await.unwrap());
    assert_eq!(state.lock("demo").await.unwrap(), None);
    assert!(!state.release("demo", again).await.unwrap());
    assert_eq!(google.names("state"), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_native_lock_is_not_sandcastles_and_any_other_record_is_another_writers() {
    let google = Arc::new(Google::default());
    let state = state(&google).await;
    // as `tofu` writes it, creating a missing state object: not Sandcastle's
    let native = r#"{"ID":"5c0bd1c8-8f4b-5ee2-a2e1-4b0e2a4f0c11","Operation":"init","Info":"","Who":"me@laptop","Version":"1.13.11","Created":"2026-12-07T10:00:00.123456Z","Path":"gs://state/demo/default.tflock"}"#;
    google.put("state", "demo/default.tflock", native.as_bytes(), None);
    assert_eq!(state.lock("demo").await.unwrap(), None);
    // in OpenTofu's lock info shape at Sandcastle's object
    google.put("state", "demo/sandcastle.lock", native.as_bytes(), None);
    let found = state.lock("demo").await.unwrap().unwrap();
    assert_eq!(
        (found.id.as_str(), found.holder.as_str()),
        ("5c0bd1c8-8f4b-5ee2-a2e1-4b0e2a4f0c11", "me@laptop")
    );
    assert_eq!(
        state.take("demo", "exec-1").await.unwrap(),
        Took::Held(found)
    );
    let generation = google
        .put("state", "other/sandcastle.lock", b"locked\n", None)
        .unwrap();
    let other = state.lock("other").await.unwrap().unwrap();
    assert_eq!(other.id, generation.to_string());
    assert_eq!(other.holder, "unknown");
    assert_eq!(other.generation, generation);
}
