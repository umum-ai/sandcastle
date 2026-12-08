//! The services a staging may have left outside its state, against the
//! services double: both labels required, every page read, each with its
//! creation time and whether the deployer made it; one removed only while
//! it is the service found.

use std::{sync::Arc, time::Duration};

use sandcastle_core::{
    clock::ManualClock,
    providers::{Labelled, Remnants},
};
use sandcastle_gcp::{credentials::Credentials, double::Google, remnants::CloudRunServices};

const DEPLOYER: &str = "d@p.iam.gserviceaccount.com";
const AT: Duration = Duration::from_hours(500_000);

/// The remnants of the instance `epic-a` on the double at `base`.
fn remnants(base: &str) -> CloudRunServices {
    let clock = Arc::new(ManualClock::new(Duration::ZERO));
    let credentials = Arc::new(Credentials::metadata(base, clock.clone()));
    let places = (("p", "europe-west1"), ("epic-a", DEPLOYER));
    CloudRunServices::new(base, places.0, places.1, credentials, clock)
}

fn at(id: &str) -> String {
    format!("projects/p/locations/europe-west1/services/{id}")
}

#[tokio::test]
async fn the_services_of_the_staging_and_the_instance_are_listed_from_every_page() {
    let google = Arc::new(Google::default());
    google.services.page(2);
    let base = google.clone().serve().await;
    let remnants = remnants(&base);
    let services = &google.services;
    let mine = [("sandcastle", "demo"), ("sandcastle-instance", "epic-a")];
    let hello = services.service(&at("a-hello"), &mine, DEPLOYER, AT);
    let other = [("sandcastle", "demo"), ("sandcastle-instance", "epic-b")];
    services.service(&at("b-other-instance"), &other, DEPLOYER, AT);
    services.service(
        &at("c-no-instance"),
        &[("sandcastle", "demo")],
        DEPLOYER,
        AT,
    );
    services.service(
        &at("d-no-staging"),
        &[("sandcastle-instance", "epic-a")],
        DEPLOYER,
        AT,
    );
    let staging = [("sandcastle", "demo-2"), ("sandcastle-instance", "epic-a")];
    services.service(&at("e-other-staging"), &staging, DEPLOYER, AT);
    // another region's service is under another parent
    services.service(
        "projects/p/locations/us-east1/services/f-elsewhere",
        &mine,
        DEPLOYER,
        AT,
    );
    let web = services.service(&at("g-web"), &mine, DEPLOYER, AT);
    let found = remnants.containers("demo").await.unwrap();
    let labelled = |id: &str, uid: &str| Labelled {
        name: at(id),
        id: uid.into(),
        created: Some(AT),
        by_instance: true,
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
    let credentials = Arc::new(Credentials::fixed("nope", clock.clone()));
    let places = (("p", "europe-west1"), ("epic-a", DEPLOYER));
    let remnants = CloudRunServices::new(&base, places.0, places.1, credentials, clock);
    let e = remnants.containers("demo").await.unwrap_err();
    assert!(format!("{e:#}").contains("401"), "{e:#}");
}

/// A service another identity created is not the instance's; one is
/// removed only while its `uid` is the one found: replaced under its name,
/// the new one stays.
#[tokio::test]
async fn a_service_is_removed_only_while_it_is_the_one_found() {
    let google = Arc::new(Google::default());
    let base = google.clone().serve().await;
    let remnants = remnants(&base);
    let services = &google.services;
    let mine = [("sandcastle", "demo"), ("sandcastle-instance", "epic-a")];
    services.service(&at("a-ours"), &mine, DEPLOYER, AT);
    services.service(&at("b-theirs"), &mine, "someone@example.com", AT);
    let found = remnants.containers("demo").await.unwrap();
    let ours: Vec<_> = found.iter().map(|l| l.by_instance).collect();
    assert_eq!(ours, [true, false]);

    let replaced = services.service(&at("b-theirs"), &mine, DEPLOYER, AT);
    assert!(!remnants.remove(&found[1]).await.unwrap());
    assert_eq!(services.services()[&at("b-theirs")], replaced);
    assert!(remnants.remove(&found[0]).await.unwrap());
    assert!(!services.services().contains_key(&at("a-ours")));
    assert!(!remnants.remove(&found[0]).await.unwrap());
}
