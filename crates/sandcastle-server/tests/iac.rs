//! The IaC binary an execution runs (PRD §9.2, `docs/bundles.md`): the
//! shipped `tofu` with no download, another version downloaded from the
//! release source, verified against its published checksum and kept, and
//! exactly the bundle's executable for a replay and a destroy. Only the
//! release source's fetch and the IaC runner are doubles: verifying,
//! extracting and keeping run on the harness's data directory.

mod common;

use std::path::{Path, PathBuf};

use common::{CONFIG, Harness, TTL, block, exe, ticks_until};
use sandcastle_core::{
    binaries::{self, FETCH_BOUND},
    bundles::{self, IacBinary},
    staging::Status,
};
use serde_json::{Value, json};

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

/// Every file of the instance's kept binaries, partial ones included.
fn kept_files(h: &Harness) -> Vec<PathBuf> {
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => walk(&path, found),
                false => found.push(path),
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
    assert!(kept_files(&h).is_empty());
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

#[tokio::test]
async fn a_config_naming_terraform_fails_at_iac_and_runs_nothing() {
    let h = Harness::new();
    h.reconfigure(&config("terraform", "1.14.0"));
    invoked(&h);
    let (step, message) = failed(&h, "demo").await;
    assert_eq!(step, "iac");
    assert!(
        message.contains("Terraform is not supported yet"),
        "{message}"
    );
    assert_eq!(invoked(&h), Vec::<String>::new());
    assert!(h.iac.applies.lock().unwrap().is_empty());
    assert!(h.releases.asked.lock().unwrap().is_empty());
}

/// A cold request whose archive does not match its published checksum:
/// nothing kept, nothing of it run; the staging it leaves is destroyed with
/// nothing resolved.
#[tokio::test]
async fn a_mismatched_archive_fails_at_iac_with_both_checksums_and_keeps_nothing() {
    let h = Harness::new();
    let listed = "e".repeat(64);
    let url = publish(&h, OLDER, "release", Some(&listed));
    let received = h.releases.sha256(&url);
    h.reconfigure(&config("tofu", OLDER));
    let (step, message) = failed(&h, "demo").await;
    assert_eq!(step, "iac");
    for named in ["tofu", OLDER, &url, &listed, &received] {
        assert!(message.contains(named), "{named}: {message}");
    }
    assert!(kept_files(&h).is_empty());
    assert_eq!(invoked(&h), [shipped(&h)]);
    assert!(h.iac.applies.lock().unwrap().is_empty());

    let asked = h.releases.asked.lock().unwrap().len();
    let result = h.destroyed("demo").await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(invoked(&h), Vec::<String>::new());
    assert_eq!(h.releases.asked.lock().unwrap().len(), asked);
}

/// A version the source does not have and a source that refuses fail at
/// `iac` naming the binary, the version and the URL; such a staging expires
/// with nothing resolved and no IaC command.
#[tokio::test]
async fn a_missing_version_or_a_refused_fetch_fails_at_iac_naming_the_url() {
    let h = Harness::new();
    let _expiry = h.serve_background();
    h.reconfigure(&config("tofu", "9.9.9"));
    let (step, message) = failed(&h, "gone").await;
    let (_, sums, _) = binaries::urls(&h.settings.iac_releases, "9.9.9", "linux_amd64");
    assert_eq!(step, "iac");
    assert!(
        message.starts_with(&format!("tofu 9.9.9: downloading {sums} failed")),
        "{message}"
    );
    assert!(message.contains("404"), "{message}");

    publish(&h, OLDER, "release", None);
    *h.releases.refused.lock().unwrap() = true;
    h.reconfigure(&config("tofu", OLDER));
    let expires = h.now().as_secs() + TTL;
    let (step, message) = failed(&h, "refused").await;
    let (_, sums, _) = binaries::urls(&h.settings.iac_releases, OLDER, "linux_amd64");
    assert_eq!(step, "iac");
    assert!(
        message.starts_with(&format!("tofu {OLDER}: downloading {sums} failed")),
        "{message}"
    );
    assert!(message.contains("Connection refused"), "{message}");
    assert!(kept_files(&h).is_empty());

    invoked(&h);
    let asked = h.releases.asked.lock().unwrap().len();
    ticks_until(&h, expires, "refused", 1).await;
    h.run("refused", 2).await;
    let result = block(h.wait("refused", 2, 0).await.unwrap());
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(invoked(&h), Vec::<String>::new());
    assert_eq!(h.releases.asked.lock().unwrap().len(), asked);
}

/// A source that never answers: once the clock passes the bound the fetch
/// fails as one that does not answer, and the next execution needing that
/// version is not held by it.
#[tokio::test]
async fn a_fetch_with_no_answer_fails_at_its_bound_and_the_next_execution_proceeds() {
    let h = Harness::new();
    publish(&h, OLDER, "release", None);
    *h.releases.hang.lock().unwrap() = true;
    h.reconfigure(&config("tofu", OLDER));
    h.create("slow", json!({})).await.unwrap();
    let result = h.driven(h.run("slow", 1)).await;
    assert_eq!(result.phases["iac"], FETCH_BOUND.as_secs());
    let error = result.error.unwrap();
    let (_, sums, _) = binaries::urls(&h.settings.iac_releases, OLDER, "linux_amd64");
    assert_eq!(error.step, "iac");
    assert_eq!(
        error.message,
        format!("tofu {OLDER}: {sums} did not answer within 120s")
    );
    assert!(kept_files(&h).is_empty());

    *h.releases.hang.lock().unwrap() = false;
    h.ready("next", json!({})).await;
    assert_eq!(
        iac_events(&h, "next", 1).await[0]["event"],
        "iac_downloaded"
    );
}

/// A dead apply replayed after the approved config names another version,
/// the kept executable removed: its version is downloaded again and the
/// runner gets an executable of the bundle's checksum; a release whose
/// executable is another ends the replay at `iac` with nothing run.
#[tokio::test]
async fn a_replay_runs_its_bundles_version_downloaded_again_or_nothing() {
    let h = Harness::new();
    publish(&h, OLDER, "release", None);
    h.reconfigure(&config("tofu", OLDER));
    for name in ["one", "two"] {
        h.create(name, json!({})).await.unwrap();
        h.crash_at("after-pending", name, 1).await;
    }
    let bytes = exe(OLDER, "release");
    let digest = journal(&h, "one")["pending"]["bundle"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(recorded(&h, "one-1", &digest).checksum, sha256(&bytes));
    h.reconfigure(&config("tofu", OTHER));
    std::fs::remove_file(kept(&h, OLDER, &bytes)).unwrap();
    invoked(&h);

    sandcastle_server::reconcile(&h.ops).await;
    let result = h.run("one", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let events = iac_events(&h, "one", 1).await;
    assert_eq!(events.last().unwrap()["event"], "iac_downloaded");
    assert_eq!(events.last().unwrap()["version"], OLDER);
    let applied = h.iac.applies.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        sha256(&std::fs::read(&applied.request.binary).unwrap()),
        sha256(&bytes)
    );

    std::fs::remove_file(kept(&h, OLDER, &bytes)).unwrap();
    publish(&h, OLDER, "rebuilt", None);
    invoked(&h);
    let applies = h.iac.applies.lock().unwrap().len();
    let result = h.run("two", 1).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "iac");
    assert!(error.message.contains(&sha256(&bytes)), "{}", error.message);
    assert!(
        error.message.contains(&sha256(&exe(OLDER, "rebuilt"))),
        "{}",
        error.message
    );
    assert_eq!(invoked(&h), Vec::<String>::new());
    assert_eq!(h.iac.applies.lock().unwrap().len(), applies);
}

/// Stagings created under one version are destroyed with it after the
/// approved config names another: the kept executable removed, it is
/// downloaded again; with its bytes changed, it is downloaded again and not
/// reused.
#[tokio::test]
async fn a_destroy_runs_its_bundles_version_removed_or_altered() {
    let h = Harness::new();
    publish(&h, OLDER, "release", None);
    h.reconfigure(&config("tofu", OLDER));
    h.ready("one", json!({})).await;
    h.ready("two", json!({})).await;
    h.reconfigure(&config("tofu", OTHER));
    let bytes = exe(OLDER, "release");
    let path = kept(&h, OLDER, &bytes);

    std::fs::remove_file(&path).unwrap();
    let result = h.destroyed("one").await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    let events = iac_events(&h, "one", 2).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "iac_downloaded");
    let destroyed = h.iac.destroys.lock().unwrap()[0].clone();
    assert_eq!(destroyed.request.binary, path.display().to_string());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);

    std::fs::write(&path, exe(OLDER, "altered")).unwrap();
    let result = h.destroyed("two").await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    let events = iac_events(&h, "two", 2).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "iac_downloaded");
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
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
