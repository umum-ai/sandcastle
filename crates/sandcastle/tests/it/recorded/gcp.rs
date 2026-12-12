//! The scenario on the Google Cloud adapter: one stand whose executions run
//! as soon as Cloud Run makes them. Beside it, the instance that comes after
//! an upgrade, on the objects as they were recorded.

use std::path::Path;

use sandcastle_core::{binaries::platform, faults::Faults, staging::Status};
use serde_json::{Value, json};

use super::{
    KEPT,
    tree::{Files, restore, stored_on},
};
use crate::gcp_world::{
    AGENT, STATE, Stand, exchange, rest,
    roots::{NETWORK, NETWORK_APP, NETWORK_DNS, PLATFORM, Roots, config},
    two_services,
    walk::{destroyed, get, pass, ready},
};

/// The buckets recorded: the Store's, and the stagings' states a destroy
/// reads.
const BUCKETS: [&str; 2] = ["store", STATE];

/// The `tofu` the recorded stand ships ([`crate::gcp_world::ship`]), which
/// its bundles name.
const SHIPPED: &[u8] = b"the shipped tofu\n";

/// Runs the scenario: what the adapter stored.
pub async fn scenario() -> Files {
    let listed = two_services();
    let services = listed.split_once("  site:").unwrap().1;
    let site = format!("  site:{}", services.split_once("limits:").unwrap().0);
    let config = config()
        .replace("demo/hello,", "demo/hello, demo/site,")
        .replace("limits:", &format!("{site}limits:"));
    let stand = Stand::new(&config).await;
    stand.export_site();
    *stand.tofu.migrate.lock().unwrap() = 1;
    let serve = stand.serve(Faults::default());
    let store = stand.bucket("store");
    sandcastle_core::refresh::issue(&*store, 0, "demo-client", "demo-agent").unwrap();
    let w = Roots { stand, serve };
    w.tick().await;
    w.settled().await;
    stagings(&w).await;
    roots(&w).await;
    super::unfinished(&*store, &*w.serve.ops.builder);
    stored_on(&w.stand.google, BUCKETS)
}

/// [`KEPT`] created on a basis, its components approved, ready; `gone`
/// created and destroyed, its remover launched and done.
async fn stagings(w: &Roots) {
    let (stand, serve) = (&w.stand, &w.serve);
    ready(stand, serve, KEPT, json!({})).await;
    let agent = exchange(&serve.router, AGENT).await;
    let update = json!({"name": KEPT, "basis": "demo/hello#1"});
    let (status, body) = rest(&serve.router, "POST", "/v1/stagings", &agent, update).await;
    assert_eq!(status, 200, "{body}");
    let updated = stand.finished().await.result.unwrap();
    assert_eq!(updated.status, Status::Ready, "{updated:?}");
    ready(stand, serve, "gone", json!({})).await;
    destroyed(stand, serve, "gone").await;
    w.tick().await;
    let removed = stand.removed().await;
    assert!(removed.lines.is_ok(), "{:?}", removed.lines);
}

/// A PR applied but for one root, which an approver unlocks; one that waits
/// for the first's hold; one merged by hand.
async fn roots(w: &Roots) {
    let one = w.open(NETWORK_DNS).await;
    let approve = format!("sandcastle approve {}", w.record(one).approval.unwrap());
    w.comment(one, &approve).await;
    w.settled().await;
    w.tofu().fails(Some("dns"));
    w.apply(&w.set(one)).await;
    w.settled().await;
    w.tofu().fails(None);

    let two = w.open(NETWORK).await;
    w.approve(two).await;
    w.settled().await;
    let unlock = format!("/v1/root-locks/{PLATFORM}/dns/unlock");
    w.rest("POST", &unlock, crate::gcp_world::APPROVER).await;
    w.settled().await;

    let three = w.open(NETWORK_APP).await;
    w.merge_by_hand(three).await;
    w.settled().await;
    w.tick().await;
    w.settled().await;
}

/// The staging of the recording in `dir` on an instance that starts on its
/// objects and ships another `tofu`: past its TTL a pass destroys it with
/// the binary its bundle names, downloaded.
pub async fn outlives(dir: &Path) {
    let stand = Stand::new(&config()).await;
    stand
        .google
        .remove("store", sandcastle_core::control::CURRENT);
    restore(&stand.google, dir);
    let shipped = stand.dir.path().join("world/tofu");
    std::fs::write(shipped, b"another tofu\n").unwrap();
    let source = &stand.settings.iac_releases;
    (stand.releases).publish_for(&platform(), source, "1.13.11", SHIPPED);
    let serve = stand.serve(Faults::default());
    let before = get(&serve, KEPT).await;
    assert_eq!(before["status"], "ready", "{before:#}");

    stand.clock.advance(std::time::Duration::from_secs(3601));
    let lines = pass(&stand).await;
    let ended = stand.finished().await.result.unwrap();
    assert_eq!(ended.name, KEPT, "{lines:#?}");
    assert_eq!(ended.status, Status::Destroyed, "{ended:?}");
    let commands = stand.tofu.commands.lock().unwrap().clone();
    let destroy = commands
        .iter()
        .find(|c| c.args.iter().any(|a| a == "destroy"));
    let binary = &destroy.expect("a destroy").program;
    assert_eq!(std::fs::read(binary).unwrap(), SHIPPED);
    let state = stand
        .google
        .object(STATE, &format!("{KEPT}/default.tfstate"));
    let state = state.map(|(_, bytes)| serde_json::from_slice::<Value>(&bytes).unwrap());
    assert!(state.is_none_or(|s| s["resources"] == json!([])));
}
