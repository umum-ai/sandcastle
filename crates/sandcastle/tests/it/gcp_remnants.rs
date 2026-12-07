//! A Cloud Run service labelled for a staging but outside its state, on
//! `gcp` settings: the update meeting it ends `needs_attention`, giving for
//! it an import command that stands alone and a delete command. The import
//! (`sandcastle::gcp::import`, what `sandcastle import` runs) works from a
//! clean directory once the execution's directory is gone: the staging's
//! recorded bundle as the working tree, the `gcs` backend, the bundle's
//! inputs and environment (none of it in the caller's environment); an
//! approver's update then goes on.

use std::path::Path;

use sandcastle_core::{
    bundles::Bundle,
    faults::Faults,
    staging::{ADDRESS, Cause, Outside, Status},
};
use sandcastle_iac::gcs::BACKEND_FILE;
use serde_json::{Value, json};

use crate::gcp_world::{
    AGENT, APPROVER, CONFIG, IMAGES, STATE, Serve, Stand, exchange, rest, walk::ready,
};

const NAME: &str = "first";
const STRAY: &str = "projects/p/locations/europe-west1/services/sc-first-stray";
/// Where the operator imports it.
const AT: &str = "module.hello.google_cloud_run_v2_service.stray";

/// [`CONFIG`] giving the stack two variables in its environment.
fn config() -> String {
    format!("{CONFIG}env: {{TF_VAR_project: p, TF_VAR_region: europe-west1}}\n")
}

/// The words of a command line the import gives (no word holds a space;
/// only the placeholder is quoted).
fn words(line: &str) -> Vec<String> {
    let words = line.split_whitespace();
    words.map(|w| w.trim_matches('\'').to_owned()).collect()
}

/// The value of `--<flag>` among `words`.
fn flag<'a>(words: &'a [String], flag: &str) -> &'a str {
    let at = words.iter().position(|w| *w == format!("--{flag}"));
    &words[at.unwrap() + 1]
}

/// The update of a ready staging, meeting a labelled service outside its
/// state: it needs attention, nothing applied, naming the service. The
/// service's `uid`, its entry, and the digest of the bundle the update was
/// applying.
async fn meets_it(stand: &Stand, serve: &Serve) -> (String, Outside, String) {
    ready(stand, serve, NAME, json!({})).await;
    let labels = [("sandcastle", NAME), ("sandcastle-instance", "sc")];
    let uid = stand.google.services.service(STRAY, &labels);
    let applies = stand.tofu.applies.lock().unwrap().len();
    let agent = exchange(&serve.router, AGENT).await;
    let update = json!({"name": NAME, "overrides": {"hello": "feature"}});
    let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &agent, update).await;
    assert_eq!(status, 200, "{handle}");
    let result = stand.finished().await.result.unwrap();
    assert_eq!(result.status, Status::NeedsAttention, "{result:?}");
    assert_eq!(stand.tofu.applies.lock().unwrap().len(), applies);
    let attention = result.attention.unwrap();
    assert_eq!(attention.cause, Cause::OutsideState);
    let [outside] = attention.resources.as_slice() else {
        panic!("{attention:?}")
    };
    assert_eq!(
        (outside.name.as_str(), outside.id.as_str()),
        (STRAY, uid.as_str())
    );
    let journal = stand.journal(NAME);
    let digest = journal["bundles"].as_array().unwrap().last().unwrap();
    let digest = digest.as_str().unwrap().to_owned();
    assert_ne!(journal["good"], digest, "{journal:#}");
    (uid, outside.clone(), digest)
}

/// What the import ran in `clean` from the bundle `digest`, after the
/// first `ran` commands: the bundle's tree with the backend in its root
/// module, then `init` and `import` with the bundle's inputs and
/// environment.
fn the_import_ran(stand: &Stand, clean: &Path, digest: &str, ran: usize) {
    let key = format!("bundles/{NAME}-1/{digest}");
    let bundle: Bundle =
        serde_json::from_slice(&stand.google.object("store", &key).unwrap().1).unwrap();
    let tree = clean.join("stack");
    for file in &bundle.files {
        let bytes = std::fs::read(tree.join(&file.path)).unwrap();
        assert_eq!(bytes, file.bytes, "{}", file.path);
    }
    let root = tree.join(&bundle.path);
    let backend: Value =
        serde_json::from_slice(&std::fs::read(root.join(BACKEND_FILE)).unwrap()).unwrap();
    assert_eq!(
        backend,
        json!({"terraform": {"backend": {"gcs": {"bucket": STATE, "prefix": NAME}}}})
    );

    let commands = stand.tofu.commands.lock().unwrap()[ran..].to_vec();
    // the shipped tofu asked its version (the bundle's, built for this host)
    let [version, init, import] = commands.as_slice() else {
        panic!("{commands:#?}")
    };
    assert_eq!(version.args, ["version", "-json"]);
    let chdir = format!("-chdir={}", root.display());
    assert_eq!(
        init.args,
        [&chdir, "init", "-input=false", "-no-color", "-lock=false"]
    );
    let images = json!({"hello": format!("{IMAGES}/build@{}", bundle.inputs.images["hello"])});
    let expected = [
        chdir.as_str(),
        "import",
        "-input=false",
        "-no-color",
        "-lock=false",
        "-var",
        &format!("name={NAME}"),
        "-var",
        &format!("images={images}"),
        "-var",
        "assets={}",
        "-var",
        &format!("refs={}", json!(bundle.inputs.refs)),
        AT,
        STRAY,
    ];
    assert_eq!(import.args, expected);
    for cmd in [init, import] {
        assert_eq!(cmd.program, stand.dir.path().join("world/tofu"));
        assert_eq!(cmd.env["TF_VAR_project"], "p");
        assert_eq!(cmd.env["TF_VAR_region"], "europe-west1");
        assert_eq!(cmd.env["TF_IN_AUTOMATION"], "1");
        let cache = clean.join("plugins").display().to_string();
        assert_eq!(cmd.env["TF_PLUGIN_CACHE_DIR"], cache);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_service_outside_the_state_is_imported_from_the_recorded_bundle_in_a_clean_directory() {
    let stand = Stand::new(&config()).await;
    let serve = stand.serve(Faults::default());
    let (uid, outside, digest) = meets_it(&stand, &serve).await;
    assert_eq!(
        outside.import,
        format!(
            "sandcastle import --settings /secrets/settings/settings.yaml --name {NAME} --bundle {digest} '{ADDRESS}' {STRAY}"
        )
    );
    assert_eq!(
        outside.delete.as_deref(),
        Some("gcloud run services delete sc-first-stray --region europe-west1 --project p")
    );

    // the execution's directory is gone; the caller's environment has none of
    // the stack's variables
    std::fs::remove_dir_all(stand.dir.path().join("world/work")).unwrap();
    for var in ["TF_VAR_project", "TF_VAR_region"] {
        assert_eq!(std::env::var_os(var), None, "{var}");
    }
    let line = outside.import.replace(ADDRESS, AT);
    let words = words(&line);
    assert_eq!(words[..2], ["sandcastle", "import"]);
    let (address, id) = (&words[words.len() - 2], &words[words.len() - 1]);
    assert_eq!((address.as_str(), id.as_str()), (AT, STRAY));
    let clean = tempfile::tempdir().unwrap();
    let ran = stand.tofu.commands.lock().unwrap().len();
    let output = sandcastle::gcp::import(
        stand.execution_settings(),
        &stand.world(),
        flag(&words, "name"),
        flag(&words, "bundle"),
        address,
        id,
        clean.path(),
    )
    .await
    .unwrap();
    assert!(output.contains("Import successful!"), "{output}");
    the_import_ran(&stand, clean.path(), &digest, ran);
    let state = stand.google.object(STATE, "first/default.tfstate").unwrap();
    assert!(String::from_utf8(state.1).unwrap().contains(&uid));

    // held now: an approver's update goes on
    let approver = exchange(&serve.router, APPROVER).await;
    let update = json!({"name": NAME, "overrides": {"hello": "feature"}});
    let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &approver, update).await;
    assert_eq!(status, 200, "{handle}");
    let result = stand.finished().await.result.unwrap();
    assert_eq!(result.status, Status::Ready, "{result:?}");
}
