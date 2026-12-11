//! The reach of `env_secrets` on `gcp` settings (PRD §12): judged from
//! Secret Manager's metadata alone on every pass and at `approve-config`,
//! and a secret that cannot be read after the approval fails the run at its
//! step.

use sandcastle_core::{config::config_id, faults::Faults, staging::Status};
use serde_json::{Value, json};

use crate::gcp_world::{
    AGENT, APPROVER, CONFIG, PROJECT, Stand, exchange, rest,
    secrets::{UNREACHABLE, mapped, unreachable},
    walk::{approve, create, pass, ready},
};

const NAME: &str = "first";
const KEY: &str = "demo-key";

/// The pending config's problems, as `GET /v1/config` shows them.
async fn problems(router: &axum::Router, token: &str) -> Vec<String> {
    let (status, body) = rest(router, "GET", "/v1/config", token, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    let found = body["pending"]["problems"].as_array().unwrap().iter();
    found.map(|p| p.as_str().unwrap().to_owned()).collect()
}

/// `POST /v1/config/{id}` refused 422 `config_problems`: its message.
async fn refused(router: &axum::Router, token: &str, id: &str) -> String {
    let path = format!("/v1/config/{id}");
    let (status, body) = rest(router, "POST", &path, token, Value::Null).await;
    assert_eq!(
        (status, &body["code"]),
        (422, &json!("config_problems")),
        "{body}"
    );
    body["message"].as_str().unwrap().to_owned()
}

/// A pending config naming a secret the settings do not grant, one that does
/// not exist and one whose latest version is disabled has a problem for each,
/// naming the secret and holding no value, and is refused; the reach is
/// judged again on every pass while the config's bytes stay, and at the
/// approval; no pass or approval read a value.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unreachable_secret_is_a_config_problem_gcp() {
    let stand = Stand::new(CONFIG).await;
    let secrets = &stand.google.secrets;
    secrets.add(PROJECT, "elsewhere", "value-of-elsewhere");
    secrets.add(PROJECT, "off-key", "value-of-off");
    secrets.disable(PROJECT, "off-key");
    let serve = stand.serve(Faults::default());
    let path = "/_stand/repos/demo/control/default-branch";
    stand.on_fake(path, &format!("branch={UNREACHABLE}")).await;
    pass(&stand).await;
    let approver = exchange(&serve.router, APPROVER).await;
    let id = config_id(unreachable().as_bytes());
    let granted = "is not among the Secret Manager secrets bootstrap/gcp granted this instance";
    let ungranted = format!("env_secrets.TF_VAR_a: the secret elsewhere {granted}");
    let absent = "env_secrets.TF_VAR_b: the secret absent-key does not exist in the project p, or has no version";
    let off =
        "env_secrets.TF_VAR_c: the latest version of the secret off-key is DISABLED, not enabled";
    let router = &serve.router;
    assert_eq!(
        problems(router, &approver).await,
        [ungranted.as_str(), absent, off]
    );
    let message = refused(router, &approver, &id).await;
    for problem in [ungranted.as_str(), absent, off] {
        assert!(message.contains(problem), "{message}");
    }
    assert!(!message.contains("value-of"), "{message}");

    // a pass judges again: a secret added or enabled clears its problem, one
    // deleted brings it back, the config's bytes the same
    secrets.add(PROJECT, "absent-key", "value-of-absent");
    secrets.add(PROJECT, "off-key", "value-of-off-2");
    pass(&stand).await;
    assert_eq!(problems(router, &approver).await, [ungranted.as_str()]);
    secrets.delete(PROJECT, "absent-key");
    pass(&stand).await;
    assert_eq!(
        problems(router, &approver).await,
        [ungranted.as_str(), absent]
    );

    // restored after the last pass: the approval judges it now
    secrets.add(PROJECT, "absent-key", "value-of-absent");
    let message = refused(router, &approver, &id).await;
    assert!(
        message.contains(&ungranted) && !message.contains("absent-key"),
        "{message}"
    );
    assert!(!message.contains("value-of"), "{message}");
    // metadata alone: no pass or approval read a value, and the ungranted
    // secret was never asked for
    let calls = secrets.calls();
    assert!(calls.iter().all(|c| !c.access), "{calls:?}");
    assert!(calls.iter().all(|c| c.secret != "elsewhere"), "{calls:?}");
    assert!(calls.iter().any(|c| c.secret == "off-key"), "{calls:?}");
}

/// A run's end: its result, `failed` at `step`, its message naming the
/// secret and its variable and holding no value.
fn failed_at(result: &sandcastle_core::staging::ResultBlock, step: &str) -> String {
    assert_eq!(result.status, Status::Failed, "{result:?}");
    let error = result.error.clone().unwrap();
    assert_eq!(error.step, step, "{error:?}");
    assert!(
        error.message.contains(&format!(
            "the env secret {KEY} of TF_VAR_key cannot be read"
        )),
        "{}",
        error.message
    );
    assert!(!error.message.contains("value-of"), "{}", error.message);
    error.message
}

/// A secret denied to the converge identity after the approval fails the
/// create at its step `apply`, a secret deleted fails the destroy at
/// `destroy`; neither message holds a value and no `IaC` command ran for
/// them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unreadable_secret_fails_its_step_gcp() {
    let config = mapped(CONFIG, &format!("TF_VAR_key: {KEY}"));
    let stand = Stand::new(&config).await;
    stand.google.secrets.add(PROJECT, KEY, "value-of-demo");
    stand.google.secrets.deny(KEY);
    let serve = stand.serve(Faults::default());
    let waiting = create(&stand, &serve, NAME, json!({})).await;
    let id = waiting.approval.unwrap().id;
    let failed = approve(&stand, &serve, &id).await.1;
    let message = failed_at(&failed, "apply");
    assert!(message.contains("denied"), "{message}");
    assert!(
        stand
            .tofu
            .commands
            .lock()
            .unwrap()
            .iter()
            .all(|c| c.args.get(1).is_none_or(|a| a != "apply"))
    );

    let stand = Stand::new(&config).await;
    stand.google.secrets.add(PROJECT, KEY, "value-of-demo");
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, NAME, json!({})).await;
    stand.google.secrets.delete(PROJECT, KEY);
    let agent = exchange(&serve.router, AGENT).await;
    let path = format!("/v1/stagings/{NAME}");
    let (status, handle) = rest(&serve.router, "DELETE", &path, &agent, Value::Null).await;
    assert_eq!(status, 200, "{handle}");
    let failed = stand.finished().await.result.unwrap();
    let message = failed_at(&failed, "destroy");
    assert!(message.contains("does not exist"), "{message}");
    let commands = stand.tofu.commands.lock().unwrap().clone();
    assert!(
        commands
            .iter()
            .all(|c| c.args.get(1).is_none_or(|a| a != "destroy"))
    );
}
