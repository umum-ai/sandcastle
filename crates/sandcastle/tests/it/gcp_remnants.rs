//! A Cloud Run service labelled for a staging but outside its state, on
//! `gcp` settings: the update meeting it ends `needs_attention`, giving for
//! it an import command that stands alone and a delete command. The import
//! (`sandcastle::gcp::import`, what `sandcastle import` runs) works from a
//! clean directory once the execution's directory is gone: the staging's
//! recorded bundle as the working tree, the `gcs` backend, the bundle's
//! inputs and environment (none of it in the caller's environment); an
//! approver's update then goes on. A labelled Cloud Run job of the staging
//! that survives its destroy keeps it from ending `destroyed`.

use std::{collections::BTreeMap, path::Path, sync::Arc};

use async_trait::async_trait;
use sandcastle::gcp::World;
use sandcastle_core::clock::Clock;
use sandcastle_core::{
    binaries::{platform, sha256, urls, zip},
    bundles::Bundle,
    faults::Faults,
    process::{Cmd, Launcher, Output},
    providers::Fetch,
    staging::{ADDRESS, Cause, Outside, Status},
};
use sandcastle_gcp::double::faults::{Asked, Fault};
use sandcastle_iac::gcs::BACKEND_FILE;
use serde_json::{Value, json};

use crate::gcp_world::{
    AGENT, APPROVER, CONFIG, STATE, Serve, Stand, exchange, rest,
    tofu::{DEPLOYER, TofuDouble, VERSION},
    walk::ready,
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
    let uid = stand
        .google
        .services
        .service(STRAY, &labels, DEPLOYER, stand.clock.now());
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
/// module, the shipped tofu asked its version, then `init` and `import`
/// by `program` with the bundle's inputs and environment.
fn the_import_ran(stand: &Stand, clean: &Path, digest: &str, ran: usize, program: &Path) {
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
    let [version, init, import] = commands.as_slice() else {
        panic!("{commands:#?}")
    };
    assert_eq!(version.args, ["version", "-json"]);
    assert_eq!(version.program, stand.dir.path().join("world/tofu"));
    let chdir = format!("-chdir={}", root.display());
    assert_eq!(
        init.args,
        [&chdir, "init", "-input=false", "-no-color", "-lock=false"]
    );
    // The bundle pins the complete published reference. Import must pass it unchanged.
    let images = &bundle.inputs.images;
    assert!(stand.google.artifacts.versions().contains(&images["hello"]));
    let expected = [
        chdir.as_str(),
        "import",
        "-input=false",
        "-no-color",
        "-lock=false",
        "-var",
        &format!("name={NAME}"),
        "-var",
        &format!("images={}", json!(images)),
        "-var",
        "assets={}",
        "-var",
        &format!("refs={}", json!(bundle.inputs.refs)),
        AT,
        STRAY,
    ];
    assert_eq!(import.args, expected);
    for cmd in [init, import] {
        assert_eq!(cmd.program, program);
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
    // the shipped tofu reports the bundle's version: it runs
    let shipped = stand.dir.path().join("world/tofu");
    the_import_ran(&stand, clean.path(), &digest, ran, &shipped);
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

async fn import_stray(stand: &Stand, digest: &str, address: &str) -> anyhow::Result<String> {
    let clean = tempfile::tempdir()?;
    sandcastle::gcp::import(
        stand.execution_settings(),
        &stand.world(),
        NAME,
        digest,
        address,
        STRAY,
        clean.path(),
    )
    .await
}

/// Pause after the lock is written, before the importer sees the response.
async fn paused_import(
    stand: &Arc<Stand>,
    digest: String,
) -> (
    tokio::task::JoinHandle<anyhow::Result<String>>,
    tokio::sync::mpsc::UnboundedSender<()>,
) {
    let faults = &stand.google.faults;
    let taken = faults
        .asked()
        .iter()
        .filter(|a| **a == Asked::TookLock)
        .count();
    let release = faults.slowly(Asked::TookLock);
    let mut first = {
        let stand = stand.clone();
        tokio::spawn(async move { import_stray(&stand, &digest, AT).await })
    };
    tokio::select! {
        () = faults.until(Asked::TookLock, taken + 1) => {}
        result = &mut first => panic!("import finished without taking the lock: {result:?}"),
    }
    (first, release)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn imports_share_the_staging_lock_and_recheck_state() {
    let stand = Stand::new(&config()).await;
    let serve = stand.serve(Faults::default());
    let (_, _, digest) = meets_it(&stand, &serve).await;
    let lock = "first/sandcastle.lock";
    let (first, release) = paused_import(&stand, digest.clone()).await;
    let held = stand.google.object(STATE, lock).unwrap();
    let other = "google_cloud_run_v2_service.other";
    let error = import_stray(&stand, &digest, other).await.unwrap_err();
    assert!(error.to_string().contains("locked"), "{error:#}");
    assert_eq!(stand.google.object(STATE, lock), Some(held));
    assert!(stand.tofu.imports.lock().unwrap().is_empty());
    drop(release);
    first.await.unwrap().unwrap();
    assert_eq!(stand.google.object(STATE, lock), None);

    // The attention record still lists the service. Its UID is now in state.
    let error = import_stray(&stand, &digest, other).await.unwrap_err();
    assert!(error.to_string().contains("outside"), "{error:#}");
    assert_eq!(stand.tofu.imports.lock().unwrap().len(), 1);
    assert_eq!(stand.google.object(STATE, lock), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_update_during_import_stops_at_the_lock_and_invalidates_the_import() {
    let stand = Stand::new(&config()).await;
    let serve = stand.serve(Faults::default());
    let (_, _, digest) = meets_it(&stand, &serve).await;
    let (first, release) = paused_import(&stand, digest).await;
    let approver = exchange(&serve.router, APPROVER).await;
    let update = json!({"name": NAME, "overrides": {}});
    let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &approver, update).await;
    assert_eq!(status, 200, "{handle}");
    let result = stand.finished().await.result.unwrap();
    assert_eq!(result.status, Status::NeedsAttention, "{result:?}");
    let lock = result.attention.unwrap().lock.unwrap();
    assert_eq!(lock.holder, "sandcastle import");
    drop(release);
    let error = first.await.unwrap().unwrap_err();
    assert!(
        error.to_string().contains("changed during import"),
        "{error:#}"
    );
    assert!(stand.tofu.imports.lock().unwrap().is_empty());
    assert_eq!(stand.google.object(STATE, "first/sandcastle.lock"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn import_releases_the_lock_on_failure_and_refuses_a_replacement() {
    let stand = Stand::new(&config()).await;
    let serve = stand.serve(Faults::default());
    let (_, _, digest) = meets_it(&stand, &serve).await;
    let lock = "first/sandcastle.lock";
    let error = import_stray(&stand, &digest, "invalid").await.unwrap_err();
    assert!(error.to_string().contains("import failed"), "{error:#}");
    assert_eq!(stand.google.object(STATE, lock), None);
    let labels = [("sandcastle", NAME), ("sandcastle-instance", "sc")];
    stand
        .google
        .services
        .service(STRAY, &labels, DEPLOYER, stand.clock.now());
    let error = import_stray(&stand, &digest, AT).await.unwrap_err();
    assert!(error.to_string().contains("outside"), "{error:#}");
    assert_eq!(stand.tofu.imports.lock().unwrap().len(), 1);
    assert_eq!(stand.google.object(STATE, lock), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn import_reports_success_separately_from_a_failed_unlock() {
    let stand = Stand::new(&config()).await;
    let serve = stand.serve(Faults::default());
    let (_, _, digest) = meets_it(&stand, &serve).await;
    stand
        .google
        .faults
        .meet(Asked::Unlock, Fault::Status(503), 1);
    let error = import_stray(&stand, &digest, AT).await.unwrap_err();
    let (_, bytes) = stand.google.object(STATE, "first/sandcastle.lock").unwrap();
    let lock: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(lock["Who"], "sandcastle import");
    assert!(error.to_string().contains("import succeeded"), "{error:#}");
    assert!(error.to_string().contains(lock["ID"].as_str().unwrap()));
    assert_eq!(stand.tofu.imports.lock().unwrap().len(), 1);
}

/// The stand's `tofu`, but the shipped one fails `version` (a shim that
/// knows no version outside its project).
struct Mute(Arc<TofuDouble>, std::path::PathBuf);

#[async_trait]
impl Launcher for Mute {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        let output = self.0.run(cmd).await?;
        if cmd.program == self.1 && cmd.args.first().is_some_and(|a| a == "version") {
            anyhow::bail!("version failed");
        }
        Ok(output)
    }
    async fn spawn(&self, cmd: &Cmd, log: &Path) -> anyhow::Result<String> {
        self.0.spawn(cmd, log).await
    }
}

/// `OpenTofu`'s release of [`VERSION`] for this host at `source`.
struct Release(BTreeMap<String, Vec<u8>>);

#[async_trait]
impl Fetch for Release {
    async fn get(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        self.0
            .get(url)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("404 {url}"))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_import_takes_the_bundles_version_when_the_tofu_on_path_cannot_say_its_own() {
    let stand = Stand::new(&config()).await;
    let serve = stand.serve(Faults::default());
    let (uid, outside, digest) = meets_it(&stand, &serve).await;
    std::fs::remove_dir_all(stand.dir.path().join("world/work")).unwrap();
    let settings = stand.execution_settings();
    let exe = format!("#!/bin/sh\necho tofu {VERSION}\n").into_bytes();
    let archive = zip(&[("LICENSE", b"MPL"), ("tofu", &exe)]);
    let (url, sums, file) = urls("tofu", &settings.iac_releases, VERSION, &platform());
    let sums_text = format!("{}  {file}\n", sha256(&archive)).into_bytes();
    let shipped = stand.dir.path().join("world/tofu");
    let world = World {
        launcher: Arc::new(Mute(stand.tofu.clone(), shipped)),
        fetch: Arc::new(Release(BTreeMap::from([(url, archive), (sums, sums_text)]))),
        ..stand.world()
    };
    let words = words(&outside.import.replace(ADDRESS, AT));
    let clean = tempfile::tempdir().unwrap();
    let ran = stand.tofu.commands.lock().unwrap().len();
    let output = sandcastle::gcp::import(
        settings,
        &world,
        flag(&words, "name"),
        flag(&words, "bundle"),
        AT,
        STRAY,
        clean.path(),
    )
    .await
    .unwrap();
    assert!(output.contains("Import successful!"), "{output}");
    let downloaded = clean
        .path()
        .join("iac/tofu")
        .join(VERSION)
        .join(sha256(&exe));
    the_import_ran(&stand, clean.path(), &digest, ran, &downloaded);
    let state = stand.google.object(STATE, "first/default.tfstate").unwrap();
    assert!(String::from_utf8(state.1).unwrap().contains(&uid));
}

/// The destroy removes the job the state recorded; a labelled job of the
/// staging that survives it (outside the state) keeps it from ending
/// `destroyed`, its verification naming that job.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_destroy_a_labelled_job_survives_is_not_destroyed_and_names_it() {
    const MIGRATE: &str = "projects/p/locations/europe-west1/jobs/sc-first-hello-migrate";
    const LEFT: &str = "projects/p/locations/europe-west1/jobs/sc-first-left";
    let stand = Stand::new(CONFIG).await;
    *stand.tofu.migrate.lock().unwrap() = 1;
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, NAME, json!({})).await;
    assert!(stand.google.run.jobs().contains_key(MIGRATE));
    let labels = [("sandcastle", NAME), ("sandcastle-instance", "sc")];
    let now = stand.clock.now();
    stand
        .google
        .run
        .labelled_job(LEFT, &labels, DEPLOYER, now, 1);
    let agent = exchange(&serve.router, AGENT).await;
    let path = format!("/v1/stagings/{NAME}");
    let (status, handle) = rest(&serve.router, "DELETE", &path, &agent, Value::Null).await;
    assert_eq!(status, 200, "{handle}");
    let result = stand.finished().await.result.unwrap();
    assert_ne!(result.status, Status::Destroyed, "{result:?}");
    let error = result.error.unwrap();
    assert_eq!(error.step, "destroy");
    assert!(error.message.contains(LEFT), "{}", error.message);
    let jobs = stand.google.run.jobs();
    assert!(
        !jobs.contains_key(MIGRATE) && jobs.contains_key(LEFT),
        "{jobs:?}"
    );
}
