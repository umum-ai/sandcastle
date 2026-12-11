//! The contract suite's cleanup (`examples/contract`), on the doubles: a
//! run's sweep removes every job, service, tag key, service account with its
//! grants, repository and bucket under the suite's prefix, buckets emptied
//! first, and nothing else.

#[path = "../../examples/contract/api.rs"]
pub mod api;
#[path = "../../examples/contract/cleanup.rs"]
pub mod cleanup;
#[path = "../../examples/contract/grants.rs"]
mod grants;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{Method, StatusCode},
    routing::{delete, get},
};
use sandcastle_core::clock::ManualClock;
use sandcastle_gcp::{credentials::Credentials, double::Google};
use serde_json::{Value, json};

use api::{Api, Bases};
use cleanup::Scope;

const PARENT: &str = "projects/p/locations/europe-west1";

/// A tag key deleted before, which the list still names: its get and its
/// delete are refused.
const DELETED: &str = "tagKeys/4";

/// Resource Manager and IAM as the sweep meets them.
struct Project {
    /// The tag keys and values still there, `<name> <short name>`.
    tags: Vec<&'static str>,
    /// The emails of the service accounts still there.
    accounts: Vec<&'static str>,
    policy: Value,
}

type Shared = Arc<Mutex<Project>>;

/// Serves `project`; a delete of a tag is an operation done at once.
async fn serve(project: Shared) -> String {
    async fn list(State(project): State<Shared>, Path(kind): Path<String>) -> Json<Value> {
        let tags = project.lock().unwrap().tags.clone();
        let named = tags.iter().filter_map(|t| t.split_once(' '));
        let of_kind: Vec<_> = named
            .filter(|(name, _)| name.starts_with(&kind))
            .map(|(name, short)| json!({"name": name, "shortName": short}))
            .collect();
        Json(json!({kind: of_kind}))
    }
    async fn tag(
        State(project): State<Shared>,
        method: Method,
        Path((kind, id)): Path<(String, String)>,
    ) -> (StatusCode, Json<Value>) {
        let name = format!("{kind}/{id}");
        if name == DELETED {
            let error = json!({"code": 403, "status": "PERMISSION_DENIED"});
            return (StatusCode::FORBIDDEN, Json(json!({"error": error})));
        }
        if method == Method::DELETE {
            let tags = &mut project.lock().unwrap().tags;
            tags.retain(|t| !t.starts_with(&format!("{name} ")));
        }
        (StatusCode::OK, Json(json!({"name": name, "done": true})))
    }
    async fn policy(
        State(project): State<Shared>,
        Path((_, call)): Path<(String, String)>,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        let mut project = project.lock().unwrap();
        if call == "p:getIamPolicy" {
            // below version 3 the answer holds no conditions
            assert_eq!(body["options"]["requestedPolicyVersion"], 3);
            return Json(project.policy.clone());
        }
        assert_eq!(call, "p:setIamPolicy");
        assert_eq!(body["policy"]["etag"], project.policy["etag"]);
        project.policy = body["policy"].clone();
        Json(project.policy.clone())
    }
    async fn accounts(State(project): State<Shared>) -> Json<Value> {
        let emails = project.lock().unwrap().accounts.clone();
        let accounts = emails
            .iter()
            .map(|e| json!({"name": format!("projects/p/serviceAccounts/{e}"), "email": e}));
        Json(json!({"accounts": accounts.collect::<Vec<_>>()}))
    }
    async fn dismiss(State(project): State<Shared>, Path(email): Path<String>) -> Json<Value> {
        project.lock().unwrap().accounts.retain(|e| *e != email);
        Json(json!({}))
    }
    let app = Router::new()
        .route("/v3/{kind}", get(list))
        .route("/v3/{kind}/{id}", get(tag).delete(tag).post(policy))
        .route("/v1/projects/p/serviceAccounts", get(accounts))
        .route("/v1/projects/p/serviceAccounts/{email}", delete(dismiss))
        .with_state(project);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

/// Google with what is the suite's and, beside each, what is not.
fn google() -> Arc<Google> {
    let google = Arc::new(Google::default());
    google.accept("ya29.contract");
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
    google
}

#[tokio::test]
async fn the_sweep_removes_what_carries_the_prefix_and_nothing_else() {
    let google = google();
    let base = google.clone().serve().await;
    let kept = json!({"role": "roles/run.admin", "members": ["serviceAccount:sandcastle-deployer@p"],
        "condition": {"title": "not-the-instance", "expression": "!resource.matchTagId('a', 'b')"}});
    let project: Shared = Arc::new(Mutex::new(Project {
        tags: vec![
            "tagKeys/1 sc-contract-tag",
            "tagValues/2 own",
            "tagKeys/3 sandcastle-instance",
            "tagKeys/4 sc-contract-tag",
        ],
        accounts: vec!["sc-contract-1@p", "sandcastle-deployer@p"],
        policy: json!({"version": 3, "etag": "read", "bindings": [
            kept,
            {"role": "roles/run.admin", "members": ["serviceAccount:sc-contract-1@p"]},
            {"role": "roles/owner", "members": ["user:someone@p", "deleted:serviceAccount:sc-contract-0@p?uid=7"]},
        ]}),
    }));
    let resources = serve(project.clone()).await;

    let clock = Arc::new(ManualClock::new(Duration::ZERO));
    let api = Api {
        credentials: Arc::new(Credentials::fixed("ya29.contract", clock.clone())),
        clock,
    };
    let bases = Bases {
        storage: base.clone(),
        run: base.clone(),
        artifacts: base,
        iam: resources.clone(),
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
            "grants in p".to_owned(),
            "service account projects/p/serviceAccounts/sc-contract-1@p".to_owned(),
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

    {
        let project = project.lock().unwrap();
        let left = ["tagKeys/3 sandcastle-instance", "tagKeys/4 sc-contract-tag"];
        assert_eq!(project.tags, left);
        assert_eq!(project.accounts, ["sandcastle-deployer@p"]);
        let owner = json!({"role": "roles/owner", "members": ["user:someone@p"]});
        assert_eq!(project.policy["bindings"], json!([kept, owner]));
        assert_eq!(project.policy["version"], 3);
    }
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
