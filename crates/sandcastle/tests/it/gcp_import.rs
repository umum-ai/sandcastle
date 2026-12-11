//! `import` (`sandcastle::gcp::import`) of a staging with an asset service
//! on `gcp` settings: the bundle records the asset by digest, and the `IaC`
//! binary is given its files as a directory, pulled by that digest from
//! Artifact Registry with the operator's own Google credential.

use std::sync::Arc;

use sandcastle::gcp::World;
use sandcastle_core::{
    bundles::Bundle,
    clock::Clock,
    faults::Faults,
    staging::{ADDRESS, Status},
};
use sandcastle_gcp::credentials::Credentials;
use serde_json::{Value, json};

use crate::gcp_world::{
    AGENT, Stand,
    assets::{SITE, files},
    exchange, rest,
    tofu::DEPLOYER,
};

const NAME: &str = "first";
const STRAY: &str = "projects/p/locations/europe-west1/services/sc-first-stray";
/// Where the operator imports it.
const AT: &str = "module.site.google_cloud_run_v2_service.stray";
/// The operator's own Google access token.
const OPERATOR: &str = "ya29.operator";

/// The value of `--<flag>` in the command line `line`.
fn flag(line: &str, flag: &str) -> String {
    let words: Vec<&str> = line.split_whitespace().collect();
    let at = words.iter().position(|w| *w == format!("--{flag}"));
    words[at.unwrap() + 1].to_owned()
}

/// The ready staging's update meets a labelled service outside its state
/// and needs attention: the import command it prints for it, the assets the
/// update's bundle records, and the import's output in a clean directory,
/// run as the operator, with the commands the `IaC` binary ran then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn import_materializes_the_bundles_assets() {
    let stand = Stand::new(SITE).await;
    stand.export_site();
    let serve = stand.serve(Faults::default());
    let ready = stand.create_over_mcp(&serve, NAME).await;
    assert_eq!(ready.status, Status::Ready, "{ready:?}");
    let labels = [("sandcastle", NAME), ("sandcastle-instance", "sc")];
    let services = &stand.google.services;
    services.service(STRAY, &labels, DEPLOYER, stand.clock.now());
    let agent = exchange(&serve.router, AGENT).await;
    let update = json!({"name": NAME, "overrides": {"site": "second"}});
    let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &agent, update).await;
    assert_eq!(status, 200, "{handle}");
    let result = stand.finished().await.result.unwrap();
    assert_eq!(result.status, Status::NeedsAttention, "{result:?}");
    let attention = result.attention.unwrap();
    let [outside] = attention.resources.as_slice() else {
        panic!("{attention:?}")
    };
    let line = outside.import.replace(&format!("'{ADDRESS}'"), AT);
    let digest = flag(&line, "bundle");
    let key = format!("bundles/{NAME}-1/{digest}");
    let bundle: Bundle =
        serde_json::from_slice(&stand.google.object("store", &key).unwrap().1).unwrap();
    assert!(
        bundle.inputs.assets["site"].starts_with("sha256:"),
        "{bundle:?}"
    );

    // the operator's own credential, in a clean directory; the execution's
    // directory is gone
    std::fs::remove_dir_all(stand.dir.path().join("world/work")).unwrap();
    stand.google.accept(OPERATOR);
    let world = World {
        credentials: Arc::new(Credentials::fixed(OPERATOR, stand.clock.clone())),
        ..stand.world()
    };
    let (presented, ran) = (
        stand.google.artifacts.presented().len(),
        stand.tofu.commands.lock().unwrap().len(),
    );
    let clean = tempfile::tempdir().unwrap();
    let output = sandcastle::gcp::import(
        stand.execution_settings(),
        &world,
        &flag(&line, "name"),
        &digest,
        AT,
        STRAY,
        clean.path(),
    )
    .await
    .unwrap();
    assert!(output.contains("Import successful!"), "{output}");

    let presented = stand.google.artifacts.presented()[presented..].to_vec();
    assert!(!presented.is_empty(), "nothing pulled");
    assert!(presented.iter().all(|t| t == OPERATOR), "{presented:?}");
    let imports = stand.tofu.imports.lock().unwrap().clone();
    let imported = imports.last().unwrap();
    assert_eq!(imported.assets["site"], files());
    let commands = stand.tofu.commands.lock().unwrap()[ran..].to_vec();
    let import = commands
        .iter()
        .find(|c| c.args.get(1).is_some_and(|a| a == "import"));
    let args = &import.unwrap().args;
    let assets = args.iter().find_map(|a| a.strip_prefix("assets="));
    let assets: Value = serde_json::from_str(assets.unwrap()).unwrap();
    let dir = clean.path().join("assets/site").display().to_string();
    assert_eq!(assets, json!({"site": dir}));
}
