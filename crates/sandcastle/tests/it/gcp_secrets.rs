//! The config's `env_secrets` on `gcp` settings (PRD §12): each variable
//! mapped to a Secret Manager secret the settings grant, read again with the
//! converge identity for every `IaC` run, and by `import` with the
//! operator's own credential.

use std::{sync::Arc, time::Duration};

use sandcastle::gcp::World;
use sandcastle_core::{faults::Faults, staging::Status};
use sandcastle_gcp::credentials::Credentials;
use serde_json::json;

use crate::gcp_world::{
    AGENT, CONFIG, PROJECT, Stand, exchange, rest,
    secrets::mapped,
    tofu::DEPLOYER,
    walk::{create, destroyed, last_execution, pass, ready, restarted},
};

const NAME: &str = "first";
const KEY: &str = "demo-key";
/// The operator's own Google access token.
const OPERATOR: &str = "ya29.operator";
const STRAY: &str = "projects/p/locations/europe-west1/services/sc-first-stray";

/// The stand whose approved config maps `TF_VAR_key` to [`KEY`], its first
/// version `value`.
async fn stand_with(value: &str) -> Arc<Stand> {
    let stand = Stand::new(&mapped(CONFIG, &format!("TF_VAR_key: {KEY}"))).await;
    stand.google.secrets.add(PROJECT, KEY, value);
    stand
}

/// The `TF_VAR_key` of each command of the `IaC` binary running `verb`
/// so far.
fn given(stand: &Stand, verb: &str) -> Vec<String> {
    let commands = stand.tofu.commands.lock().unwrap().clone();
    let ran = commands
        .iter()
        .filter(|c| c.args.get(1).is_some_and(|a| a == verb));
    ran.map(|c| c.env["TF_VAR_key"].clone()).collect()
}

/// A create, an update, the replay of a dead apply, a destroy and the TTL's
/// expiry each read the secret again: a version added since the run before
/// is the one the stack is given.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn env_secret_reaches_every_run_gcp() {
    let stand = stand_with("one-1a2b").await;
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, NAME, json!({})).await;
    assert_eq!(given(&stand, "apply"), ["one-1a2b"]);

    stand.google.secrets.add(PROJECT, KEY, "two-3c4d");
    ready(&stand, &serve, NAME, json!({"hello": "feature"})).await;
    assert_eq!(given(&stand, "apply"), ["one-1a2b", "two-3c4d"]);

    // an update dies mid-apply; the value changes before its replay
    let reached = stand.faults.arm("mid-apply");
    let agent = exchange(&serve.router, AGENT).await;
    let body = json!({"name": NAME, "overrides": {}});
    let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &agent, body).await;
    assert_eq!(status, 200, "{handle}");
    let seq = handle["seq"].as_u64().unwrap();
    reached.await.unwrap();
    let cancelled = last_execution(&stand);
    stand.cancel(&cancelled).await;
    stand.google.secrets.add(PROJECT, KEY, "three-5e6f");
    let lines = pass(&stand).await;
    assert!(restarted(&lines, NAME, seq, &cancelled, 2), "{lines:#?}");
    let replayed = stand.finished().await.result.unwrap();
    assert_eq!(replayed.status, Status::Ready, "{replayed:?}");
    assert_eq!(given(&stand, "apply").last().unwrap(), "three-5e6f");

    stand.google.secrets.add(PROJECT, KEY, "four-7a8b");
    destroyed(&stand, &serve, NAME).await;
    assert_eq!(given(&stand, "destroy"), ["four-7a8b"]);

    ready(&stand, &serve, "old", json!({})).await;
    stand.google.secrets.add(PROJECT, KEY, "five-9c0d");
    stand.clock.advance(Duration::from_hours(1));
    pass(&stand).await;
    let expired = stand.finished().await.result.unwrap();
    assert_eq!(expired.status, Status::Destroyed, "{expired:?}");
    assert_eq!(given(&stand, "destroy"), ["four-7a8b", "five-9c0d"]);
    // every read was by the version then newest, over the settings' grant
    assert!(stand.google.secrets.calls().iter().all(|c| c.secret == KEY));
}

/// `import` from a bundle reads the secret again with the operator's own
/// credential; the import command the seq shows names the bundle and
/// holds no value.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn env_secret_reaches_import_gcp() {
    let stand = stand_with("one-1a2b").await;
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, NAME, json!({})).await;
    let labels = [("sandcastle", NAME), ("sandcastle-instance", "sc")];
    (stand.google.services).service(
        STRAY,
        &labels,
        DEPLOYER,
        sandcastle_core::clock::Clock::now(&*stand.clock),
    );
    stand.google.secrets.add(PROJECT, KEY, "two-3c4d");
    let result = create(&stand, &serve, NAME, json!({"hello": "feature"})).await;
    assert_eq!(result.status, Status::NeedsAttention, "{result:?}");
    let [outside] = result.attention.unwrap().resources.try_into().unwrap();
    assert!(outside.import.contains("--bundle"), "{}", outside.import);
    for value in ["one-1a2b", "two-3c4d"] {
        assert!(!outside.import.contains(value), "{}", outside.import);
    }

    stand.google.secrets.add(PROJECT, KEY, "six-1e2f");
    stand.google.accept(OPERATOR);
    let world = World {
        credentials: Arc::new(Credentials::fixed(OPERATOR, stand.clock.clone())),
        ..stand.world()
    };
    let words: Vec<&str> = outside.import.split_whitespace().collect();
    let after = |flag: &str| {
        let at = words.iter().position(|w| *w == flag).unwrap();
        words[at + 1].to_owned()
    };
    let clean = tempfile::tempdir().unwrap();
    let at = "module.site.google_cloud_run_v2_service.stray";
    let output = sandcastle::gcp::import(
        stand.execution_settings(),
        &world,
        &after("--name"),
        &after("--bundle"),
        at,
        STRAY,
        clean.path(),
    )
    .await
    .unwrap();
    assert!(output.contains("Import successful!"), "{output}");
    assert_eq!(given(&stand, "import"), ["six-1e2f"]);
}
