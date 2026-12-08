//! The contract suite's cleanup (`examples/contract`), on the doubles: a
//! run's sweep removes every job, repository and bucket under the suite's
//! prefix, buckets emptied first, and nothing else.

#[path = "../../examples/contract/api.rs"]
mod api;
#[path = "../../examples/contract/cleanup.rs"]
mod cleanup;

use std::{sync::Arc, time::Duration};

use sandcastle_core::clock::ManualClock;
use sandcastle_gcp::{credentials::Credentials, double::Google};
use serde_json::json;

use api::{Api, Bases};
use cleanup::Scope;

const PARENT: &str = "projects/p/locations/europe-west1";

#[tokio::test]
async fn the_sweep_removes_what_carries_the_prefix_and_nothing_else() {
    let google = Arc::new(Google::default());
    google.accept("ya29.contract");
    let base = google.clone().serve().await;
    google.run.job(&format!("{PARENT}/jobs/sc-contract-job"));
    google
        .run
        .job(&format!("{PARENT}/jobs/sandcastle-converge"));
    google
        .artifacts
        .repository(&format!("{PARENT}/repositories/sc-contract-images"));
    google.artifacts.push(
        "europe-west1-docker.pkg.dev/p/sc-contract-images/build:t",
        "sha256:1",
    );
    google.artifacts.push(
        "europe-west1-docker.pkg.dev/p/sandcastle-images/build:t",
        "sha256:2",
    );
    google.bucket("sc-contract-p");
    google.put("sc-contract-p", "contract/default.tfstate", b"{}", None);
    google.put("sc-contract-p", "contract/with space", b"{}", None);
    google.put("sandcastle-store", "config/current", b"{}", None);
    google.page(1);

    let clock = Arc::new(ManualClock::new(Duration::ZERO));
    let api = Api {
        credentials: Arc::new(Credentials::fixed("ya29.contract", clock)),
    };
    let bases = Bases {
        storage: base.clone(),
        run: base.clone(),
        artifacts: base,
    };
    let scope = Scope {
        api: &api,
        bases: &bases,
        project: "p",
        region: "europe-west1",
        prefix: "sc-contract",
    };

    let removed = cleanup::sweep(&scope).await.unwrap();
    assert_eq!(
        removed,
        [
            format!("job {PARENT}/jobs/sc-contract-job"),
            format!("repository {PARENT}/repositories/sc-contract-images"),
            "bucket sc-contract-p".to_owned(),
        ]
    );
    assert_eq!(cleanup::left(&scope).await.unwrap(), Vec::<String>::new());
    assert_eq!(
        cleanup::sweep(&scope).await.unwrap(),
        Vec::<String>::new(),
        "a second sweep finds nothing"
    );

    let jobs = api
        .list(&format!("{}/v2/{PARENT}/jobs", bases.run), "jobs")
        .await
        .unwrap();
    let names: Vec<_> = jobs.iter().map(|j| j["name"].clone()).collect();
    assert_eq!(names, [json!(format!("{PARENT}/jobs/sandcastle-converge"))]);
    assert_eq!(
        google
            .artifacts
            .repositories()
            .into_iter()
            .collect::<Vec<_>>(),
        [format!("{PARENT}/repositories/sandcastle-images")]
    );
    assert_eq!(
        google.buckets().into_iter().collect::<Vec<_>>(),
        ["sandcastle-store"]
    );
    assert_eq!(google.names("sandcastle-store"), ["config/current"]);
}
