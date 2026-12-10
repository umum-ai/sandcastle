//! The Store on Cloud Storage keeps the shared contract against the double,
//! whose generations are nonsequential, its lists in pages.

use std::{sync::Arc, time::Duration};

use sandcastle_core::{clock::ManualClock, store::Store};
use sandcastle_gcp::{credentials::Credentials, double::Google, storage::GcsStore};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cloud_storage_store_keeps_the_contract() {
    let google = Arc::new(Google::default());
    google.page(2);
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    let credentials = Arc::new(Credentials::metadata(&base, clock));
    let store = GcsStore::new(&base, "store", credentials);
    sandcastle_core::store::contract(&store);
    assert_eq!(
        google.names("store"),
        ["journal/a", "journal/ab", "receipts/b"]
    );
    // the generations are Cloud Storage's, not a count
    assert!(store.get("journal/ab").unwrap().unwrap().generation > 1_000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_without_a_valid_token_fails_naming_the_answer() {
    let google = Arc::new(Google::default());
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::ZERO));
    let store = GcsStore::new(&base, "store", Arc::new(Credentials::fixed("nope", clock)));
    let error = store.get("journal/a").unwrap_err().to_string();
    assert!(
        error.contains("401") && error.contains("Invalid Credentials"),
        "{error}"
    );
}
