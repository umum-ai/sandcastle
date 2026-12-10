//! The contract suite's cleanup (`examples/contract`), on the doubles: a
//! run's sweep removes every job, service, tag key, repository and bucket
//! under the suite's prefix, buckets emptied first, and nothing else.

#[path = "../../examples/contract/api.rs"]
mod api;
#[path = "../../examples/contract/cleanup.rs"]
mod cleanup;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{delete, get},
};
use sandcastle_core::clock::ManualClock;
use sandcastle_gcp::{credentials::Credentials, double::Google};
use serde_json::{Value, json};

use api::{Api, Bases};
use cleanup::Scope;

const PARENT: &str = "projects/p/locations/europe-west1";

/// Resource Manager's tags as the sweep meets them: the keys and values
/// still there, `<name> <short name>`; a delete is an operation done at once.
type Tags = Arc<Mutex<Vec<&'static str>>>;

async fn tags(tags: Tags) -> String {
    async fn list(State(tags): State<Tags>, Path(kind): Path<String>) -> Json<Value> {
        let tags = tags.lock().unwrap().clone();
        let named = tags.iter().filter_map(|t| t.split_once(' '));
        let of_kind: Vec<_> = named
            .filter(|(name, _)| name.starts_with(&kind))
            .map(|(name, short)| json!({"name": name, "shortName": short}))
            .collect();
        Json(json!({kind: of_kind}))
    }
    async fn remove(
        State(tags): State<Tags>,
        Path((kind, id)): Path<(String, String)>,
    ) -> Json<Value> {
        let name = format!("{kind}/{id} ");
        tags.lock().unwrap().retain(|t| !t.starts_with(&name));
        Json(json!({"done": true}))
    }
    let app = Router::new()
        .route("/v3/{kind}", get(list))
        .route("/v3/{kind}/{id}", delete(remove))
        .with_state(tags);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

#[tokio::test]
async fn the_sweep_removes_what_carries_the_prefix_and_nothing_else() {
    let google = Arc::new(Google::default());
    google.accept("ya29.contract");
    let base = google.clone().serve().await;
    google.run.job(&format!("{PARENT}/jobs/sc-contract-job"));
    google
        .run
        .job(&format!("{PARENT}/jobs/sandcastle-converge"));
    for name in ["sc-contract-service", "sandcastle-serve"] {
        let name = format!("{PARENT}/services/{name}");
        google
            .services
            .service(&name, &[], "someone@p", Duration::ZERO);
    }
    let tagged: Tags = Arc::new(Mutex::new(vec![
        "tagKeys/1 sc-contract-tag",
        "tagValues/2 own",
        "tagKeys/3 sandcastle-instance",
    ]));
    let resources = tags(tagged.clone()).await;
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
        resources,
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
            format!("service {PARENT}/services/sc-contract-service"),
            "tag key tagKeys/1".to_owned(),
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

    assert_eq!(*tagged.lock().unwrap(), ["tagKeys/3 sandcastle-instance"]);
    let services = google.services.services().into_keys().collect::<Vec<_>>();
    assert_eq!(services, [format!("{PARENT}/services/sandcastle-serve")]);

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
