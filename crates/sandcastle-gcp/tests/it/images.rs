//! The Images on Artifact Registry against the double: the tags listed over
//! pages and grouped by version, a tag removed by its name, a version
//! deleted only once no tag is left on it and never with force.

use std::{sync::Arc, time::Duration};

use sandcastle_core::{
    clock::ManualClock,
    providers::{Image, Images},
};
use sandcastle_gcp::{credentials::Credentials, double::Google, images::ArtifactImages};

const IMAGES: &str = "europe-west1-docker.pkg.dev/p/images";
const PACKAGE: &str = "projects/p/locations/europe-west1/repositories/images/packages/build";
const A: &str = "sha256:aaaa";
const B: &str = "sha256:bbbb";

async fn stand() -> (Arc<Google>, ArtifactImages) {
    let google = Arc::new(Google::default());
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    let images = ArtifactImages {
        base: base.clone(),
        package: PACKAGE.into(),
        images: IMAGES.into(),
        credentials: Arc::new(Credentials::metadata(&base, clock.clone())),
        clock,
    };
    (google, images)
}

fn tag(tag: &str) -> String {
    format!("{IMAGES}/build:{tag}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tags_over_pages_are_grouped_by_their_version() {
    let (google, images) = stand().await;
    assert_eq!(images.list().await.unwrap(), Vec::<Image>::new());
    for (t, digest) in [("one", A), ("two", B), ("three", A)] {
        google.artifacts.push(&tag(t), digest);
    }
    // another package of the repository is not Sandcastle's
    google.artifacts.push(&format!("{IMAGES}/other:x"), A);
    google.artifacts.page(1);
    let listed = images.list().await.unwrap();
    assert_eq!(
        listed,
        [
            Image {
                id: A.into(),
                tags: vec![tag("one"), tag("three")],
            },
            Image {
                id: B.into(),
                tags: vec![tag("two")],
            },
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tag_is_removed_once_and_only_sandcastles() {
    let (google, images) = stand().await;
    google.artifacts.push(&tag("one"), A);
    assert!(images.untag(&tag("one")).await.unwrap());
    assert!(!images.untag(&tag("one")).await.unwrap());
    assert!(google.artifacts.tags().is_empty());
    // the version stays: removing a tag deletes no version
    assert_eq!(google.artifacts.versions(), [format!("{IMAGES}/build@{A}")]);
    for foreign in [format!("{IMAGES}/other:one"), tag("a/b"), tag("")] {
        let error = images.untag(&foreign).await.unwrap_err().to_string();
        assert!(error.contains("not a tag of Sandcastle's"), "{error}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_version_is_deleted_only_once_untagged_never_forced() {
    let (google, images) = stand().await;
    google.artifacts.push(&tag("one"), A);
    google.artifacts.push(&tag("two"), B);
    images.untag(&tag("one")).await.unwrap();
    // tagless: deleted, through its operation
    images.delete(A).await.unwrap();
    // tagged: accepted, its operation ending FAILED_PRECONDITION; kept, and
    // that is done
    images.delete(B).await.unwrap();
    // absent: done
    images.delete(A).await.unwrap();
    assert_eq!(google.artifacts.versions(), [format!("{IMAGES}/build@{B}")]);
    assert_eq!(google.artifacts.tags().len(), 1);
    assert!(!google.artifacts.forced());
    let error = images.delete("sha256:a/b").await.unwrap_err().to_string();
    assert!(error.contains("not an image's id"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_without_a_token_is_refused_and_the_removal_stays_outstanding() {
    let (google, images) = stand().await;
    // a token the double never issued
    let denied = ArtifactImages {
        credentials: Arc::new(Credentials::fixed("ya29.unknown", images.clock.clone())),
        ..images
    };
    google.artifacts.push(&tag("one"), A);
    for error in [
        denied.list().await.unwrap_err(),
        denied.untag(&tag("one")).await.unwrap_err(),
        denied.delete(A).await.unwrap_err(),
    ] {
        assert!(error.to_string().contains("401"), "{error}");
    }
    assert_eq!(google.artifacts.tags().len(), 1);
}
