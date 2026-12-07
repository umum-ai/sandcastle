//! The services a staging may have left outside its state, against the
//! services double: both labels required, every page read.

use std::{sync::Arc, time::Duration};

use sandcastle_core::{
    clock::ManualClock,
    providers::{Labelled, Remnants},
};
use sandcastle_gcp::{credentials::Credentials, double::Google, remnants::CloudRunServices};

fn at(id: &str) -> String {
    format!("projects/p/locations/europe-west1/services/{id}")
}

#[tokio::test]
async fn the_services_of_the_staging_and_the_instance_are_listed_from_every_page() {
    let google = Arc::new(Google::default());
    google.services.page(2);
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::ZERO));
    let credentials = Arc::new(Credentials::metadata(&base, clock));
    let remnants = CloudRunServices::new(&base, "p", "europe-west1", "epic-a", credentials);
    let services = &google.services;
    let mine = [("sandcastle", "demo"), ("sandcastle-instance", "epic-a")];
    let hello = services.service(&at("a-hello"), &mine);
    let other = [("sandcastle", "demo"), ("sandcastle-instance", "epic-b")];
    services.service(&at("b-other-instance"), &other);
    services.service(&at("c-no-instance"), &[("sandcastle", "demo")]);
    services.service(&at("d-no-staging"), &[("sandcastle-instance", "epic-a")]);
    let staging = [("sandcastle", "demo-2"), ("sandcastle-instance", "epic-a")];
    services.service(&at("e-other-staging"), &staging);
    // another region's service is under another parent
    services.service("projects/p/locations/us-east1/services/f-elsewhere", &mine);
    let web = services.service(&at("g-web"), &mine);
    let found = remnants.containers("demo").await.unwrap();
    let labelled = |id: &str, uid: &str| Labelled {
        name: at(id),
        id: uid.into(),
    };
    assert_eq!(
        found,
        [labelled("a-hello", &hello), labelled("g-web", &web)]
    );
    services.drop_service(&at("a-hello"));
    let found = remnants.containers("demo").await.unwrap();
    assert_eq!(found, [labelled("g-web", &web)]);
    assert_eq!(
        remnants.containers("gone").await.unwrap(),
        Vec::<Labelled>::new()
    );
}

#[tokio::test]
async fn a_list_without_a_valid_token_fails_naming_the_answer() {
    let google = Arc::new(Google::default());
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::ZERO));
    let credentials = Arc::new(Credentials::fixed("nope", clock));
    let remnants = CloudRunServices::new(&base, "p", "europe-west1", "epic-a", credentials);
    let e = remnants.containers("demo").await.unwrap_err();
    assert!(format!("{e:#}").contains("401"), "{e:#}");
}
