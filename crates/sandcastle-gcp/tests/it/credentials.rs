//! The metadata server's token is kept until a minute before it expires, by
//! the injected clock; a fixed token is used as it is.

use std::{sync::Arc, time::Duration};

use sandcastle_core::clock::ManualClock;
use sandcastle_gcp::{
    credentials::Credentials,
    double::{Google, TOKEN_SECONDS},
};

#[tokio::test]
async fn the_metadata_token_is_fetched_again_near_its_end() {
    let google = Arc::new(Google::default());
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    let credentials = Credentials::metadata(&base, clock.clone());
    let first = credentials.token().await.unwrap();
    clock.advance(Duration::from_secs(TOKEN_SECONDS - 61));
    assert_eq!(credentials.token().await.unwrap(), first);
    assert_eq!(google.issued(), 1);
    clock.advance(Duration::from_secs(1));
    assert_ne!(credentials.token().await.unwrap(), first);
    assert_eq!(google.issued(), 2);
}

#[tokio::test]
async fn a_fixed_token_is_given_as_it_is() {
    let clock = Arc::new(ManualClock::new(Duration::ZERO));
    let credentials = Credentials::fixed("ya29.host", clock);
    assert_eq!(credentials.token().await.unwrap(), "ya29.host");
}
