//! An asset bundle holding a link out of its extraction directory, on every
//! adapter (PRD §11.1: the service's code is not trusted): its step fails
//! naming its digest before any `IaC` command, and nothing of it reaches the
//! stack, for a create, a replay and an import.

use std::sync::Arc;

use sandcastle_core::{
    assets,
    bundles::{self, Bundle},
    staging::{Journal, ResultBlock, Status},
    store::Store,
};
use serde_json::json;

use crate::common::{CONFIG, FakeDocker, Harness};
use crate::gcp_world::{
    Stand,
    assets::{FILES, SITE, TARGET},
};

/// The link every case holds, and what the refusal says of it.
const LINK: (&str, &str) = ("leak", "../secret");
const REFUSED: &str = "it holds leak, a link to ../secret outside its directory";

/// `result` failed at `iac`, naming the asset `digest` and the link.
fn refused_at_iac(result: &ResultBlock, digest: &str) {
    let error = result.error.as_ref().expect("an error");
    assert_eq!(
        (result.status, error.step.as_str()),
        (Status::Failed, "iac")
    );
    assert!(error.message.contains(digest), "{}", error.message);
    assert!(error.message.contains(REFUSED), "{}", error.message);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_escaping_link_never_reaches_the_stack() {
    local_create_and_replay().await;
    gcp_create_and_import().await;
}

/// The local adapter: a create whose build exports the link, and the replay
/// of a dead apply whose registry now serves the link under the digest the
/// pending bundle pins.
async fn local_create_and_replay() {
    let site = "  site: {repo: demo/site, build: {dockerfile: Dockerfile, target: assets, output: assets}}";
    let config = CONFIG.replace("limits:", &format!("{site}\nlimits:"));
    let h = Harness::with_config("test", Arc::<FakeDocker>::default(), &config);
    *h.builder.links.lock().unwrap() = vec![(LINK.0.into(), LINK.1.into())];
    h.create("aa", json!({})).await.unwrap();
    let invoked = h.iac.invoked.lock().unwrap().len();
    let result = h.run("aa", 1).await;
    refused_at_iac(&result, &result.builds["site"].digest);
    assert_eq!(h.iac.invoked.lock().unwrap().len(), invoked);
    assert!(h.iac.applies.lock().unwrap().is_empty());

    let h = Harness::with_config("test", Arc::<FakeDocker>::default(), &config);
    h.create("aa", json!({})).await.unwrap();
    // its execution killed once its pending bundle is recorded
    let (id, reached) = (h.executor.last("aa"), h.faults.arm("after-pending"));
    let converge = h.converge_as(&id);
    tokio::select! {
        biased;
        _ = reached => {}
        r = converge.run("aa", 1) => panic!("ran to its end: {r:?}"),
    }
    h.executor.kill(&id);
    let journal = h.store.get("journal/aa").unwrap().unwrap();
    let journal: Journal = serde_json::from_slice(&journal.value).unwrap();
    let digest = journal.result.builds["site"].digest.clone();
    let layer = h.registry.layer_of("aa-1", &digest).unwrap();
    h.registry.layers.lock().unwrap().insert(layer, escaping());
    let (invoked, applies) = (
        h.iac.invoked.lock().unwrap().len(),
        h.iac.applies.lock().unwrap().len(),
    );
    refused_at_iac(&h.run("aa", 1).await, &digest);
    assert_eq!(h.iac.invoked.lock().unwrap().len(), invoked);
    assert_eq!(h.iac.applies.lock().unwrap().len(), applies);
}

/// A gzipped tar of a page and [`LINK`], as a stage could export them.
fn escaping() -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "<p>site</p>").unwrap();
    std::os::unix::fs::symlink(LINK.1, dir.path().join(LINK.0)).unwrap();
    assets::pack(dir.path()).unwrap()
}

/// The `gcp` adapter: a create whose Cloud Build build publishes the link,
/// then the import of a bundle recording that asset.
async fn gcp_create_and_import() {
    let stand = Stand::new(SITE).await;
    stand.google.build.export(TARGET, &FILES, &[LINK]);
    let serve = stand.serve(sandcastle_core::faults::Faults::default());
    let result = stand.create_over_mcp(&serve, "first").await;
    let digest = result.builds["site"].digest.clone();
    refused_at_iac(&result, &digest);
    assert_eq!(*stand.tofu.commands.lock().unwrap(), []);

    // a ready staging's bundle, recorded for `first` with the asset `digest`
    stand.export_site();
    let ready = stand.create_over_mcp(&serve, "second").await;
    assert_eq!(ready.status, Status::Ready, "{ready:?}");
    let store = stand.bucket("store");
    let good = stand.journal("second")["good"].as_str().unwrap().to_owned();
    let mut bundle: Bundle = bundles::read(&*store, "second-1", &good).unwrap();
    bundle.inputs.name = "first".into();
    bundle.inputs.assets.insert("site".into(), digest.clone());
    let recorded = bundles::store(&*store, "first-1", &bundle, false).unwrap();
    let ran = stand.tofu.commands.lock().unwrap().len();
    let dir = tempfile::tempdir().unwrap();
    let address = "module.site.google_cloud_run_v2_service.service";
    let id = "projects/p/locations/europe-west1/services/sc-first-site";
    let world = stand.world();
    let settings = stand.execution_settings();
    let imported = sandcastle::gcp::import(
        settings,
        &world,
        "first",
        &recorded,
        address,
        id,
        dir.path(),
    );
    let error = format!("{:#}", imported.await.unwrap_err());
    assert!(error.contains(&digest), "{error}");
    assert!(error.contains(REFUSED), "{error}");
    assert_eq!(stand.tofu.commands.lock().unwrap().len(), ran);
    assert!(stand.tofu.imports.lock().unwrap().is_empty());
}
