//! The problems of a config's `read_state` on `gcp` settings (PRD §12,
//! criteria 1–4): a source the settings do not list, one in the stagings'
//! state bucket, one in a bucket the instance writes and one whose state
//! does not exist, each named, judged on every pass and at the approval.

use sandcastle_core::{config::config_id, faults::Faults};
use serde_json::Value;

use crate::gcp_world::{
    APPROVER, CONFIG, Stand, exchange,
    read_state::{
        FOUNDATION, IN_STATE, IN_STORE, NETWORK, READ_STATE, SPACED, UNLISTED, object, problematic,
    },
    rest,
    walk::pass,
};

/// The pending config's problems, as `GET /v1/config` shows them.
async fn problems(router: &axum::Router, token: &str) -> Vec<String> {
    let (status, body) = rest(router, "GET", "/v1/config", token, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    let found = body["pending"]["problems"].as_array().unwrap().iter();
    found.map(|p| p.as_str().unwrap().to_owned()).collect()
}

/// `POST /v1/config/{id}`: its status and message.
async fn approval(router: &axum::Router, token: &str, id: &str) -> (u16, String) {
    let path = format!("/v1/config/{id}");
    let (status, body) = rest(router, "POST", &path, token, Value::Null).await;
    (
        status,
        body["message"].as_str().unwrap_or_default().to_owned(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_state_problems_gcp() {
    let stand = Stand::new(CONFIG).await;
    stand.share(FOUNDATION, "hello");
    stand.share(SPACED, "hello");
    let serve = stand.serve(Faults::default());
    let path = "/_stand/repos/demo/control/default-branch";
    stand.on_fake(path, &format!("branch={READ_STATE}")).await;
    pass(&stand).await;
    let (router, approver) = (&serve.router, exchange(&serve.router, APPROVER).await);
    let id = config_id(problematic().as_bytes());
    let unlisted = format!(
        "read_state: {UNLISTED} is not listed in the instance settings' cloud.gcp.read_state"
    );
    let alias = format!(
        "read_state: {IN_STATE} aliases into the stagings' own state: gs://state is their state bucket"
    );
    let overlap = format!(
        "read_state: {IN_STORE} overlaps what a run could write: gs://store is a bucket the instance writes"
    );
    let missing = format!("read_state: {NETWORK} does not exist");
    let all = [unlisted.as_str(), &alias, &overlap, &missing];
    assert_eq!(problems(router, &approver).await, all);
    let (status, message) = approval(router, &approver, &id).await;
    assert_eq!(status, 422, "{message}");
    for problem in all {
        assert!(message.contains(problem), "{message}");
    }

    // the network state made: the next pass judges it, the bytes the same
    stand.share(NETWORK, "net");
    pass(&stand).await;
    assert_eq!(problems(router, &approver).await, &all[..3]);
    let (bucket, name) = object(NETWORK);
    stand.google.remove(&bucket, &name);
    pass(&stand).await;
    assert_eq!(problems(router, &approver).await, all);
    // and the approval judges it now
    stand.share(NETWORK, "net");
    let (_, message) = approval(router, &approver, &id).await;
    assert!(
        !message.contains(&missing) && message.contains(&unlisted),
        "{message}"
    );

    // judged by the settings and an object's metadata: no listed state's
    // content was read, nothing outside the listed objects asked for
    for call in stand.google.storage_calls() {
        if call.bucket != "store" {
            assert_eq!(call.method, "GET", "{call:?}");
            assert!(call.object.ends_with("/default.tfstate"), "{call:?}");
            assert!(
                call.bucket != "elsewhere" && call.bucket != "state",
                "{call:?}"
            );
        }
    }
}
