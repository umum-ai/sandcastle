//! The `IaC` binary an execution runs (PRD §9.2, `docs/bundles.md`): the
//! shipped `tofu` with no download, another version downloaded from the
//! release source, verified against its published checksum and kept, and
//! exactly the bundle's executable for a replay and a destroy; Terraform the
//! same way from `HashiCorp`'s releases (`terraform_releases`), never the
//! shipped `tofu`. Only the release source's fetch and the `IaC` runner are
//! doubles: verifying, extracting and keeping run on the harness's data
//! directory.

use crate::common;

use std::path::{Path, PathBuf};

use common::{CONFIG, Harness, TTL, block, exe, exe_of, registry_checks::Fault, ticks_until};
use sandcastle_core::{
    binaries::{self, TERRAFORM_OFFICIAL},
    bundles::{self, IacBinary},
    providers::Prober,
    staging::Status,
};
use serde_json::{Value, json};

mod bundle_version;
mod download_failures;

const OLDER: &str = "1.12.0";
const OTHER: &str = "1.11.0";

/// [`CONFIG`] naming `binary` at `version`.
fn config(binary: &str, version: &str) -> String {
    CONFIG.replace(
        "stack: {repo",
        &format!("iac: {{binary: {binary}, version: {version}}}\nstack: {{repo"),
    )
}

/// The release source publishes `version` built as `build`: its archive's
/// URL.
fn publish(h: &Harness, version: &str, build: &str, listed: Option<&str>) -> String {
    let source = h.settings.iac_releases.clone();
    h.releases
        .publish(&source, version, &exe(version, build), listed)
}

fn sha256(bytes: &[u8]) -> String {
    binaries::sha256(bytes)
}

/// The kept executable of `version` whose bytes are `bytes`.
fn kept(h: &Harness, version: &str, bytes: &[u8]) -> PathBuf {
    let dir = h.data.path().join("iac/tofu").join(version);
    dir.join(sha256(bytes))
}

/// The Terraform release `version` built as `build`, published under the
/// instance's `terraform_releases`: its archive's URL.
fn publish_terraform(h: &Harness, version: &str, build: &str, listed: Option<&str>) -> String {
    let source = h.settings.terraform_releases.clone();
    let bytes = exe_of("terraform", version, build);
    h.releases
        .publish_of("terraform", &source, version, &bytes, listed)
}

/// The kept Terraform executable of `version` whose bytes are `bytes`.
fn kept_terraform(h: &Harness, version: &str, bytes: &[u8]) -> PathBuf {
    let dir = h.data.path().join("iac/terraform").join(version);
    dir.join(sha256(bytes))
}

/// Every file of the instance's kept binaries, partial ones included.
fn kept_files(h: &Harness) -> Vec<PathBuf> {
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, found);
            } else {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    walk(&h.data.path().join("iac"), &mut found);
    found
}

/// The `iac_downloaded` and `iac_reused` events of a seq, without `at`.
async fn iac_events(h: &Harness, name: &str, seq: u64) -> Vec<Value> {
    let logs = h.logs(name, seq).await.unwrap();
    let events = logs["events"].as_array().unwrap().iter();
    events
        .filter(|e| e["event"].as_str().is_some_and(|k| k.starts_with("iac_")))
        .map(|e| {
            let mut e = e.clone();
            e.as_object_mut().unwrap().remove("at");
            e
        })
        .collect()
}

fn journal(h: &Harness, name: &str) -> Value {
    let record = &h.store.dump()[&format!("journal/{name}")];
    serde_json::from_slice(&record.value).unwrap()
}

/// What the bundle `digest` of the incarnation `inc` records of its binary.
fn recorded(h: &Harness, inc: &str, digest: &str) -> IacBinary {
    let record = &h.store.dump()[&bundles::bundle_key(inc, digest)];
    serde_json::from_slice::<bundles::Bundle>(&record.value)
        .unwrap()
        .iac
}

fn invoked(h: &Harness) -> Vec<String> {
    std::mem::take(&mut *h.iac.invoked.lock().unwrap())
}

fn shipped(h: &Harness) -> String {
    h.shipped().display().to_string()
}

async fn failed(h: &Harness, name: &str) -> (String, String) {
    let handle = h.create(name, json!({})).await.unwrap();
    let result = h.run(name, handle["seq"].as_u64().unwrap()).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    (error.step, error.message)
}

/// How the download of a source that never answers ends.
const SILENT: &str = "asked 5 times, the last time: nothing came for 20s";

#[tokio::test]
async fn the_shipped_tofu_runs_with_nothing_downloaded() {
    let h = Harness::new();
    for (name, text) in [
        ("one", CONFIG.to_owned()),
        ("two", config("tofu", "1.13.11")),
    ] {
        h.reconfigure(&text);
        h.ready(name, json!({})).await;
        assert_eq!(iac_events(&h, name, 1).await, Vec::<Value>::new());
        let digest = journal(&h, name)["good"].as_str().unwrap().to_owned();
        let shipped_bytes = std::fs::read(h.shipped()).unwrap();
        let iac = recorded(&h, &format!("{name}-1"), &digest);
        assert_eq!(
            (iac.binary.as_str(), iac.version.as_str(), iac.checksum),
            ("tofu", "1.13.11", sha256(&shipped_bytes))
        );
        let applies = h.iac.applies.lock().unwrap().clone();
        assert_eq!(applies.last().unwrap().request.binary, shipped(&h));
    }
    assert!(h.releases.asked.lock().unwrap().is_empty());
    assert_eq!(kept_files(&h), [] as [std::path::PathBuf; 0]);
    assert!(invoked(&h).iter().all(|b| *b == shipped(&h)));
}

#[tokio::test]
async fn another_version_is_downloaded_once_verified_kept_and_reused() {
    let h = Harness::new();
    let url = publish(&h, OLDER, "release", None);
    let published = h.releases.sha256(&url);
    h.reconfigure(&config("tofu", OLDER));
    h.ready("one", json!({})).await;
    assert_eq!(
        iac_events(&h, "one", 1).await,
        [
            json!({"event": "iac_downloaded", "binary": "tofu", "version": OLDER, "url": url, "checksum": published})
        ]
    );
    let bytes = exe(OLDER, "release");
    let path = kept(&h, OLDER, &bytes);
    assert_eq!(kept_files(&h), std::slice::from_ref(&path));
    let digest = journal(&h, "one")["good"].as_str().unwrap().to_owned();
    let iac = recorded(&h, "one-1", &digest);
    assert_eq!(
        (
            iac.binary.as_str(),
            iac.version.as_str(),
            iac.checksum.as_str()
        ),
        ("tofu", OLDER, sha256(&bytes).as_str())
    );
    let path = path.display().to_string();
    assert_eq!(h.iac.applies.lock().unwrap()[0].request.binary, path);
    // the shipped binary was asked its version, and nothing else ran before
    // the requested one was verified
    assert_eq!(invoked(&h)[0], shipped(&h));

    let asked = h.releases.asked.lock().unwrap().len();
    h.ready("two", json!({})).await;
    assert_eq!(
        iac_events(&h, "two", 1).await,
        [
            json!({"event": "iac_reused", "binary": "tofu", "version": OLDER, "checksum": sha256(&bytes)})
        ]
    );
    assert_eq!(h.releases.asked.lock().unwrap().len(), asked);
    assert_eq!(h.iac.applies.lock().unwrap()[1].request.binary, path);
}

/// The shipped `tofu` replaced by another build: a destroy of a bundle made
/// with it downloads its version, whose executable matches the bundle.
#[tokio::test]
async fn a_replaced_shipped_tofu_is_recovered_by_a_matching_download() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    let original = std::fs::read(h.shipped()).unwrap();
    let source = h.settings.iac_releases.clone();
    h.releases.publish(&source, "1.13.11", &original, None);
    std::fs::write(h.shipped(), exe("1.13.11", "replaced")).unwrap();
    invoked(&h);
    let result = h.destroyed("demo").await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(
        iac_events(&h, "demo", 2).await[0]["event"],
        "iac_downloaded"
    );
    let path = kept(&h, "1.13.11", &original).display().to_string();
    assert_eq!(h.iac.destroys.lock().unwrap()[0].request.binary, path);
    assert!(invoked(&h).iter().all(|b| *b == path));
}

const TF: &str = "1.17.3";

/// A config naming Terraform: `HashiCorp`'s layout requested from the
/// Terraform source (the setting's default, `HashiCorp`'s own), the event and
/// the bundle naming `terraform`; the demo stack, trusted under `OpenTofu` and
/// read the same by both binaries, waits for no approval; a second staging
/// and an update with another web ref reuse the kept executable.
#[tokio::test]
async fn terraform_is_downloaded_from_hashicorps_layout_kept_and_reused() {
    let h = Harness::new();
    let url = publish_terraform(&h, TF, "release", None);
    assert_eq!(
        url,
        format!("{TERRAFORM_OFFICIAL}/{TF}/terraform_{TF}_linux_amd64.zip")
    );
    let published = h.releases.sha256(&url);
    h.reconfigure(&config("terraform", TF));
    invoked(&h);
    let a = h.ready("aa", json!({})).await;
    assert_eq!(a.approval, None);
    assert_eq!(
        iac_events(&h, "aa", 1).await,
        [
            json!({"event": "iac_downloaded", "binary": "terraform", "version": TF, "url": url, "checksum": published})
        ]
    );
    let (_, sums, _) = binaries::urls("terraform", TERRAFORM_OFFICIAL, TF, "linux_amd64");
    assert_eq!(*h.releases.asked.lock().unwrap(), [sums, url]);
    let bytes = exe_of("terraform", TF, "release");
    let path = kept_terraform(&h, TF, &bytes);
    assert_eq!(kept_files(&h), std::slice::from_ref(&path));
    let digest = journal(&h, "aa")["good"].as_str().unwrap().to_owned();
    let iac = recorded(&h, "aa-1", &digest);
    assert_eq!(
        (iac.binary.as_str(), iac.version.as_str(), iac.checksum),
        ("terraform", TF, sha256(&bytes))
    );
    let applied = h.iac.applies.lock().unwrap()[0].clone();
    assert_eq!(applied.binary, "terraform");
    assert_eq!(applied.request.iac, "terraform");
    let path = path.display().to_string();
    assert_eq!(applied.request.binary, path);
    // nothing but the verified Terraform ran: the shipped tofu was not asked
    assert!(invoked(&h).iter().all(|b| *b == path));

    let asked = h.releases.asked.lock().unwrap().len();
    h.ready("bb", json!({})).await;
    let reused = json!({"event": "iac_reused", "binary": "terraform", "version": TF, "checksum": sha256(&bytes)});
    assert_eq!(iac_events(&h, "bb", 1).await, std::slice::from_ref(&reused));
    let update = h.ready("aa", json!({"web": "feature"})).await;
    assert_eq!(update.seq, 2);
    assert_eq!(iac_events(&h, "aa", 2).await, [reused]);
    let page = h.targets.get(&update.urls["web"]).await.unwrap().body;
    assert!(page.contains(&update.composition["web"].sha), "{page}");
    assert_eq!(h.releases.asked.lock().unwrap().len(), asked);
    assert!(invoked(&h).iter().all(|b| *b == path));
}

/// The shipped `tofu` stands in only for `tofu`: Terraform at the version
/// it reports is downloaded, and the shipped one never runs.
#[tokio::test]
async fn a_terraform_config_at_the_shipped_tofus_version_never_runs_the_shipped_tofu() {
    let h = Harness::new();
    publish_terraform(&h, "1.13.11", "release", None);
    h.reconfigure(&config("terraform", "1.13.11"));
    invoked(&h);
    h.ready("demo", json!({})).await;
    let events = iac_events(&h, "demo", 1).await;
    assert_eq!(events[0]["event"], "iac_downloaded");
    assert_eq!(events[0]["binary"], "terraform");
    let ran = invoked(&h);
    assert!(!ran.is_empty() && !ran.contains(&shipped(&h)), "{ran:?}");
    let applied = h.iac.applies.lock().unwrap()[0].clone();
    assert_eq!(applied.binary, "terraform");
    let bytes = exe_of("terraform", "1.13.11", "release");
    assert_eq!(
        applied.request.binary,
        kept_terraform(&h, "1.13.11", &bytes).display().to_string()
    );
}

/// A tampered checksum, a missing release and a silent source each fail at
/// `iac` naming the URL and the reason; nothing of that version is kept,
/// and no `IaC` command runs (the shipped `tofu` is not even asked).
#[tokio::test]
async fn a_tampered_missing_or_silent_terraform_source_fails_at_iac_and_runs_nothing() {
    let h = Harness::new();
    let listed = "e".repeat(64);
    let url = publish_terraform(&h, "1.17.2", "release", Some(&listed));
    let received = h.releases.sha256(&url);
    h.reconfigure(&config("terraform", "1.17.2"));
    invoked(&h);
    let (step, message) = failed(&h, "tampered").await;
    assert_eq!(step, "iac");
    for named in ["terraform 1.17.2", &url, &listed, &received] {
        assert!(message.contains(named), "{named}: {message}");
    }

    h.reconfigure(&config("terraform", "0.0.1"));
    let (step, message) = failed(&h, "missing").await;
    let (_, sums, _) = binaries::urls("terraform", TERRAFORM_OFFICIAL, "0.0.1", "linux_amd64");
    assert_eq!(step, "iac");
    assert!(
        message.starts_with(&format!("terraform 0.0.1: downloading {sums} failed")),
        "{message}"
    );
    assert!(message.contains("404"), "{message}");

    publish_terraform(&h, TF, "release", None);
    h.releases.meet("", usize::MAX, Fault::Silent);
    h.reconfigure(&config("terraform", TF));
    h.create("silent", json!({})).await.unwrap();
    let result = Box::pin(h.through_silence(h.run("silent", 1))).await;
    let (_, sums, _) = binaries::urls("terraform", TERRAFORM_OFFICIAL, TF, "linux_amd64");
    let error = result.error.unwrap();
    assert_eq!(error.step, "iac");
    assert_eq!(
        error.message,
        format!("terraform {TF}: downloading {sums} failed: {SILENT}")
    );

    assert_eq!(kept_files(&h), [] as [std::path::PathBuf; 0]);
    assert_eq!(invoked(&h), Vec::<String>::new());
    assert!(h.iac.applies.lock().unwrap().is_empty());
}

/// Terraform stagings after the current config switched to `OpenTofu`, the
/// kept Terraform removed each time: a destroy and an expiry download the
/// bundle's version again, run the executable of the bundle's checksum,
/// and name `terraform`; the shipped `tofu` never runs for them.
#[tokio::test]
async fn destroy_and_expiry_run_the_bundles_terraform_after_a_switch_to_opentofu() {
    let h = Harness::new();
    let _expiry = h.serve_background();
    let url = publish_terraform(&h, TF, "release", None);
    h.reconfigure(&config("terraform", TF));
    h.ready("aa", json!({})).await;
    let expires = h.now().as_secs() + TTL;
    h.ready("bb", json!({})).await;
    let bytes = exe_of("terraform", TF, "release");
    let path = kept_terraform(&h, TF, &bytes);
    let checksum = |name: &str| {
        let digest = journal(&h, name)["good"].as_str().unwrap().to_owned();
        recorded(&h, &format!("{name}-1"), &digest).checksum
    };
    let (a_checksum, b_checksum) = (checksum("aa"), checksum("bb"));
    assert_eq!(
        path.file_name().unwrap().to_str(),
        Some(a_checksum.as_str())
    );

    h.reconfigure(CONFIG);
    std::fs::remove_file(&path).unwrap();
    invoked(&h);
    let result = h.destroyed("aa").await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    let events = iac_events(&h, "aa", 2).await;
    assert_eq!(events.len(), 1);
    assert_eq!(
        (
            &events[0]["event"],
            &events[0]["binary"],
            &events[0]["version"],
            &events[0]["url"]
        ),
        (
            &json!("iac_downloaded"),
            &json!("terraform"),
            &json!(TF),
            &json!(url)
        )
    );
    let destroyed = h.iac.destroys.lock().unwrap()[0].clone();
    assert_eq!(
        (destroyed.binary.as_str(), destroyed.request.iac.as_str()),
        ("terraform", "terraform")
    );
    assert_eq!(destroyed.request.binary, path.display().to_string());
    assert_eq!(binaries::sha256(&std::fs::read(&path).unwrap()), a_checksum);
    assert_eq!(h.iac.addresses("aa").unwrap(), [] as [String; 0]);

    std::fs::remove_file(&path).unwrap();
    ticks_until(&h, expires, "bb", 1).await;
    h.run("bb", 2).await;
    let result = block(h.wait("bb", 2, 0).await.unwrap());
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    let events = iac_events(&h, "bb", 2).await;
    assert_eq!(
        (
            &events[0]["event"],
            &events[0]["binary"],
            &events[0]["version"]
        ),
        (&json!("iac_downloaded"), &json!("terraform"), &json!(TF))
    );
    assert_eq!(kept_files(&h), [path.parent().unwrap().join(&b_checksum)]);
    let destroyed = h.iac.destroys.lock().unwrap()[1].clone();
    assert_eq!(destroyed.binary, "terraform");
    assert_eq!(h.iac.addresses("bb").unwrap(), [] as [String; 0]);
    assert!(!invoked(&h).contains(&shipped(&h)));
}

/// A dead Terraform apply replayed after the current config switched to
/// `OpenTofu`, the kept executable removed: Terraform's version is
/// downloaded again and its executable, of the bundle's checksum, runs.
#[tokio::test]
async fn a_replay_of_a_terraform_bundle_runs_its_terraform_after_a_switch_to_opentofu() {
    let h = Harness::new();
    publish_terraform(&h, TF, "release", None);
    h.reconfigure(&config("terraform", TF));
    h.create("demo", json!({})).await.unwrap();
    h.crash_at("after-pending", "demo", 1).await;
    let digest = journal(&h, "demo")["pending"]["bundle"]
        .as_str()
        .unwrap()
        .to_owned();
    let recorded = recorded(&h, "demo-1", &digest);
    h.reconfigure(CONFIG);
    let bytes = exe_of("terraform", TF, "release");
    std::fs::remove_file(kept_terraform(&h, TF, &bytes)).unwrap();
    invoked(&h);

    sandcastle_server::reconcile(&h.ops).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let events = iac_events(&h, "demo", 1).await;
    let last = events.last().unwrap();
    assert_eq!(
        (&last["event"], &last["binary"]),
        (&json!("iac_downloaded"), &json!("terraform"))
    );
    let applied = h.iac.applies.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        (applied.binary.as_str(), applied.request.iac.as_str()),
        ("terraform", "terraform")
    );
    assert_eq!(
        sha256(&std::fs::read(&applied.request.binary).unwrap()),
        recorded.checksum
    );
    assert!(!invoked(&h).contains(&shipped(&h)));
}

/// Two Terraform stagings created at once both reach ready, each run in
/// its own work directory (whose plugin cache is its own).
#[tokio::test]
async fn two_terraform_stagings_created_at_once_both_reach_ready() {
    let h = Harness::new();
    publish_terraform(&h, TF, "release", None);
    h.reconfigure(&config("terraform", TF));
    h.create("aa", json!({})).await.unwrap();
    h.create("bb", json!({"web": "feature"})).await.unwrap();
    let release = h.gates.hold("apply", "aa");
    let converge = h.converge_as(&h.executor.last("aa"));
    let aa = converge.run("aa", 1);
    let bb = async {
        h.gates.entered.notified().await;
        let bb = h.run("bb", 1).await;
        release.send(()).unwrap();
        bb
    };
    let (aa, bb) = tokio::join!(aa, bb);
    assert_eq!(
        (aa.unwrap().status, bb.status),
        (Status::Ready, Status::Ready)
    );
    let applies = h.iac.applies.lock().unwrap().clone();
    assert_eq!(applies.len(), 2);
    assert!(applies.iter().all(|a| a.binary == "terraform"));
    assert_ne!(applies[0].request.work, applies[1].request.work);
}
