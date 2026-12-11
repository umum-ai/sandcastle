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

/// An `authorized_user` ADC file, as `gcloud` keeps one per account.
fn adc(dir: &tempfile::TempDir, kind: &str) -> std::path::PathBuf {
    let path = dir.path().join("adc.json");
    let body = serde_json::json!({
        "type": kind,
        "client_id": "fixture.apps.googleusercontent.com",
        "client_secret": "fixture-secret",
        "refresh_token": "1//fixture-refresh",
        "account": "",
        "universe_domain": "googleapis.com",
    });
    std::fs::write(&path, body.to_string()).unwrap();
    path
}

#[tokio::test]
async fn an_authorized_user_file_s_refresh_token_gets_tokens_kept_until_near_their_end() {
    let google = Arc::new(Google::default());
    google.refresh_token("1//fixture-refresh");
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    let dir = tempfile::tempdir().unwrap();
    let file = adc(&dir, "authorized_user");
    let credentials =
        Credentials::authorized_user(&file, &format!("{base}/token"), clock.clone()).unwrap();
    let first = credentials.token().await.unwrap();
    assert!(first.starts_with("ya29.user-"), "{first}");
    clock.advance(Duration::from_secs(TOKEN_SECONDS - 61));
    assert_eq!(credentials.token().await.unwrap(), first);
    assert_eq!(google.issued(), 1);
    clock.advance(Duration::from_secs(1));
    assert_ne!(credentials.token().await.unwrap(), first);
    assert_eq!(google.issued(), 2);
}

#[tokio::test]
async fn a_refresh_token_the_endpoint_refuses_is_an_error() {
    let google = Arc::new(Google::default());
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::ZERO));
    let dir = tempfile::tempdir().unwrap();
    let file = adc(&dir, "authorized_user");
    let credentials = Credentials::authorized_user(&file, &format!("{base}/token"), clock).unwrap();
    let error = credentials.token().await.unwrap_err();
    assert!(format!("{error:#}").contains("400"), "{error:#}");
}

#[test]
fn only_an_authorized_user_file_is_taken() {
    let clock = Arc::new(ManualClock::new(Duration::ZERO));
    let dir = tempfile::tempdir().unwrap();
    let file = adc(&dir, "service_account");
    let Err(error) = Credentials::authorized_user(&file, "http://unused", clock) else {
        panic!("a service account's key was taken");
    };
    assert!(
        format!("{error:#}").contains("authorized_user"),
        "{error:#}"
    );
}
