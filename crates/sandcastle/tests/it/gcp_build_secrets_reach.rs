//! The reach of `build_secrets` on `gcp` settings (PRD §12): a source
//! outside `cloud.gcp.build_secrets`, or one Secret Manager does not have,
//! is a problem of the config on every pass and at `approve-config`;
//! `builder-access-token` needs no adopter secret and is none.

use sandcastle_core::{config::config_id, faults::Faults};
use serde_json::{Value, json};

use crate::gcp_world::{
    APPROVER, CONFIG, PROJECT, Stand, exchange, rest,
    secrets::{BUILD_UNREACHABLE, build_unreachable},
    walk::pass,
};

/// The pending config's problems, as `GET /v1/config` shows them.
async fn problems(router: &axum::Router, token: &str) -> Vec<String> {
    let (status, body) = rest(router, "GET", "/v1/config", token, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    let found = body["pending"]["problems"].as_array().unwrap().iter();
    found.map(|p| p.as_str().unwrap().to_owned()).collect()
}

/// A pending config whose `hello` builds with `elsewhere` (not granted),
/// `absent-pkg` (granted, absent) and `builder-access-token` has a problem
/// for each of the first two, naming it, and `approve-config` refuses it;
/// a pass judges again: the source added clears its problem. No pass or
/// approval read a value, nor minted a token.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn build_secrets_problems_gcp_name_each_source() {
    let stand = Stand::new(CONFIG).await;
    stand
        .google
        .secrets
        .add(PROJECT, "elsewhere", "value-of-elsewhere");
    let serve = stand.serve(Faults::default());
    let path = "/_stand/repos/demo/control/default-branch";
    stand
        .on_fake(path, &format!("branch={BUILD_UNREACHABLE}"))
        .await;
    pass(&stand).await;
    let approver = exchange(&serve.router, APPROVER).await;
    let absent = "build_secrets.gone: the secret absent-pkg does not exist in the project p, or has no version";
    let ungranted = "build_secrets.pkg: the secret elsewhere is not among the build secrets bootstrap/gcp granted this instance's builder";
    assert_eq!(
        problems(&serve.router, &approver).await,
        [absent, ungranted]
    );

    let id = config_id(build_unreachable().as_bytes());
    let path = format!("/v1/config/{id}");
    let (status, body) = rest(&serve.router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(
        (status, &body["code"]),
        (422, &json!("config_problems")),
        "{body}"
    );
    let message = body["message"].as_str().unwrap();
    for problem in [absent, ungranted] {
        assert!(message.contains(problem), "{message}");
    }
    assert!(!message.contains("builder-access-token"), "{message}");
    assert!(!message.contains("value-of"), "{message}");

    stand
        .google
        .secrets
        .add(PROJECT, "absent-pkg", "value-of-absent");
    pass(&stand).await;
    assert_eq!(problems(&serve.router, &approver).await, [ungranted]);
    let calls = stand.google.secrets.calls();
    assert!(calls.iter().all(|c| !c.access), "{calls:?}");
    assert!(calls.iter().all(|c| c.secret != "elsewhere"), "{calls:?}");
    assert_eq!(stand.google.iam.mints().len(), 0, "nothing minted");
}
