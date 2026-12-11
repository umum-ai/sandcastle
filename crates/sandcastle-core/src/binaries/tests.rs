//! The unit tests of the kept binaries: their fetch, check, keep and archive.

use std::{collections::BTreeMap, sync::Mutex};

use async_trait::async_trait;
use tokio::sync::watch;

use super::*;
use crate::{
    clock::ManualClock,
    providers::{ApplyRequest, Logged, StackOutput},
};

const SOURCE: &str = "https://releases.test/download";
const TERRAFORM_SOURCE: &str = "https://hashicorp.test/terraform";
const EXE: &[u8] = b"#!/bin/sh\necho tofu 1.12.0\n";

/// The release source: an answer per URL (none: a 404), each held
/// while `held` is.
struct Source {
    answers: BTreeMap<String, Vec<u8>>,
    held: watch::Sender<bool>,
    asked: Mutex<Vec<String>>,
    /// How many fetches came.
    fetches: watch::Sender<usize>,
}

#[async_trait]
impl Fetch for Source {
    async fn get(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        self.asked.lock().unwrap().push(url.into());
        self.fetches.send_modify(|n| *n += 1);
        let _ = self.held.subscribe().wait_for(|held| !held).await;
        self.answers
            .get(url)
            .cloned()
            .with_context(|| format!("HTTP status client error (404 Not Found) for url ({url})"))
    }
}

/// The release 1.12.0 for `linux_amd64`, its archive holding `exe`; its
/// SHA256SUMS lists `listed` for it (`None`: the archive's own).
fn release(exe: &[u8], listed: Option<&str>) -> Source {
    let archive = zip(&[("LICENSE", b"MPL"), ("tofu", exe)]);
    let (url, sums, file) = urls("tofu", SOURCE, "1.12.0", "linux_amd64");
    let sum = listed.map_or_else(|| sha256(&archive), str::to_owned);
    let text = format!(
        "{}  tofu_1.12.0_darwin_arm64.zip\n{sum}  {file}\n",
        "0".repeat(64)
    );
    Source {
        answers: BTreeMap::from([(url, archive), (sums, text.into_bytes())]),
        held: watch::Sender::new(false),
        asked: Mutex::default(),
        fetches: watch::Sender::new(0),
    }
}

fn binaries(dir: &Path, source: Arc<Source>) -> Binaries {
    Binaries {
        dir: dir.join("iac"),
        source: SOURCE.into(),
        terraform_source: TERRAFORM_SOURCE.into(),
        platform: "linux_amd64".into(),
        shipped: None,
        fetch: source,
        clock: Arc::new(ManualClock::new(Duration::ZERO)),
    }
}

/// No `IaC` command may run: there is no shipped binary to ask.
struct NoRunner;

#[async_trait]
impl IacRunner for NoRunner {
    async fn apply(&self, _: &ApplyRequest) -> anyhow::Result<Logged<StackOutput>> {
        unreachable!()
    }
    async fn destroy(&self, _: &ApplyRequest) -> anyhow::Result<String> {
        unreachable!()
    }
    async fn state(&self, _: &str, _: &str, _: &str) -> anyhow::Result<Vec<String>> {
        unreachable!()
    }
    async fn outside(
        &self,
        _: &ApplyRequest,
        _: &[crate::providers::Labelled],
    ) -> anyhow::Result<Vec<crate::staging::Outside>> {
        unreachable!()
    }
    async fn version(&self, _: &str) -> anyhow::Result<String> {
        unreachable!()
    }
    async fn remove_state(&self, _: &str) -> anyhow::Result<()> {
        unreachable!()
    }
}

fn tofu(version: &str) -> Iac {
    Iac {
        binary: "tofu".into(),
        version: version.into(),
    }
}

/// Every file under `dir`.
fn files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found
}

#[test]
fn the_urls_are_those_of_opentofus_releases() {
    let official = "https://github.com/opentofu/opentofu/releases/download/v1.12.0";
    for (platform, file) in [
        ("linux_amd64", "tofu_1.12.0_linux_amd64.zip"),
        ("linux_arm64", "tofu_1.12.0_linux_arm64.zip"),
        ("darwin_arm64", "tofu_1.12.0_darwin_arm64.zip"),
    ] {
        let (url, sums, name) = urls("tofu", OFFICIAL, "1.12.0", platform);
        assert_eq!(url, format!("{official}/{file}"));
        assert_eq!(sums, format!("{official}/tofu_1.12.0_SHA256SUMS"));
        assert_eq!(name, file);
    }
    let (url, ..) = urls(
        "tofu",
        "http://127.0.0.1:9/releases/",
        "1.10.0-rc1",
        "linux_amd64",
    );
    assert_eq!(
        url,
        "http://127.0.0.1:9/releases/v1.10.0-rc1/tofu_1.10.0-rc1_linux_amd64.zip"
    );
    assert!(
        ["linux_amd64", "linux_arm64", "darwin_arm64", "darwin_amd64"]
            .contains(&platform().as_str())
    );
}

#[test]
fn terraforms_urls_are_those_of_hashicorps_releases() {
    let official = "https://releases.hashicorp.com/terraform/1.17.3";
    for platform in ["linux_amd64", "linux_arm64", "darwin_arm64"] {
        let (url, sums, name) = urls("terraform", TERRAFORM_OFFICIAL, "1.17.3", platform);
        let file = format!("terraform_1.17.3_{platform}.zip");
        assert_eq!(url, format!("{official}/{file}"));
        assert_eq!(sums, format!("{official}/terraform_1.17.3_SHA256SUMS"));
        assert_eq!(name, file);
    }
}

/// Terraform comes from its own source, laid out as `HashiCorp`'s, and
/// the shipped `tofu` is never asked for it, even at its version.
#[tokio::test]
async fn terraform_is_downloaded_from_its_source_and_never_the_shipped_tofu() {
    const TF: &[u8] = b"#!/bin/sh\necho terraform 1.13.11\n";
    let data = tempfile::tempdir().unwrap();
    let archive = zip(&[("LICENSE", b"BUSL"), ("terraform", TF)]);
    let (url, sums, file) = urls("terraform", TERRAFORM_SOURCE, "1.13.11", "linux_amd64");
    let text = format!("{}  {file}\n", sha256(&archive));
    let source = Arc::new(Source {
        answers: BTreeMap::from([(url.clone(), archive), (sums, text.into_bytes())]),
        held: watch::Sender::new(false),
        asked: Mutex::default(),
        fetches: watch::Sender::new(0),
    });
    let shipped = data.path().join("tofu");
    std::fs::write(&shipped, EXE).unwrap();
    let binaries = Binaries {
        shipped: Some(shipped),
        ..binaries(data.path(), source.clone())
    };
    let iac = Iac {
        binary: "terraform".into(),
        version: "1.13.11".into(),
    };
    // NoRunner: asking the shipped tofu its version would panic
    let got = binaries.configured(Some(&iac), &NoRunner).await.unwrap();
    assert!(matches!(&got.got, Got::Downloaded { url: u, .. } if *u == url));
    assert_eq!(got.iac.binary, "terraform");
    assert_eq!(
        got.path,
        data.path().join("iac/terraform/1.13.11").join(sha256(TF))
    );
    let again = binaries.exact("d1", &got.iac).await.unwrap();
    assert_eq!((again.got, again.path), (Got::Kept, got.path));
    assert!(
        source
            .asked
            .lock()
            .unwrap()
            .iter()
            .all(|u| u.starts_with(TERRAFORM_SOURCE))
    );
}

#[test]
fn the_sums_file_publishes_each_archives_sha256() {
    let (a, b) = ("ab".repeat(32), "CD".repeat(32));
    let sums = format!(
        "{a}  tofu_1.12.0_linux_amd64.zip\n{b} *tofu_1.12.0_linux_arm64.zip\n{a}  tofu_1.12.0_linux_amd64.zip.sig\n"
    );
    assert_eq!(published(&sums, "tofu_1.12.0_linux_amd64.zip"), Some(a));
    assert_eq!(
        published(&sums, "tofu_1.12.0_linux_arm64.zip"),
        Some(b.to_lowercase())
    );
    assert_eq!(published(&sums, "tofu_1.12.0_darwin_arm64.zip"), None);
    assert_eq!(published("nonsense  tofu.zip\n", "tofu.zip"), None);
}

#[test]
fn the_executable_is_read_out_of_the_zip_by_its_central_directory() {
    let archive = zip(&[("CHANGELOG.md", b"## 1.12.0\n"), ("tofu", EXE)]);
    assert_eq!(unzip(&archive, "tofu").unwrap(), EXE);
    assert_eq!(unzip(&archive, "CHANGELOG.md").unwrap(), b"## 1.12.0\n");
    assert!(unzip(&archive, "terraform").is_err());
    assert!(unzip(b"not a zip", "tofu").is_err());
    // Go's writer puts the sizes after the data, and none in the local
    // header: flag 3, sizes 0.
    let mut streamed = archive;
    let at = streamed
        .windows(4)
        .rposition(|w| w == b"PK\x03\x04")
        .unwrap();
    streamed[at + 6] |= 8;
    streamed[at + 18..at + 26].fill(0);
    assert_eq!(unzip(&streamed, "tofu").unwrap(), EXE);
}

#[tokio::test]
async fn a_verified_download_is_kept_by_its_executables_checksum_and_reused() {
    let data = tempfile::tempdir().unwrap();
    let source = Arc::new(release(EXE, None));
    let binaries = binaries(data.path(), source.clone());
    let got = binaries
        .configured(Some(&tofu("1.12.0")), &NoRunner)
        .await
        .unwrap();
    let (url, ..) = urls("tofu", SOURCE, "1.12.0", "linux_amd64");
    let published = sha256(&source.answers[&url]);
    assert_eq!(got.got, Got::Downloaded { url, published });
    assert_eq!(got.iac.checksum, sha256(EXE));
    assert_eq!(
        got.path,
        data.path().join("iac/tofu/1.12.0").join(sha256(EXE))
    );
    assert_eq!(files(data.path()), vec![got.path.clone()]);
    assert_eq!(std::fs::read(&got.path).unwrap(), EXE);
    let again = binaries
        .configured(Some(&tofu("1.12.0")), &NoRunner)
        .await
        .unwrap();
    assert_eq!((again.got, again.path), (Got::Kept, got.path));
    assert_eq!(source.asked.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_failed_or_mismatched_download_leaves_nothing_in_the_data() {
    let data = tempfile::tempdir().unwrap();
    let mismatched = Arc::new(release(EXE, Some(&"e".repeat(64))));
    let e = binaries(data.path(), mismatched.clone())
        .configured(Some(&tofu("1.12.0")), &NoRunner)
        .await
        .unwrap_err();
    let (url, ..) = urls("tofu", SOURCE, "1.12.0", "linux_amd64");
    let received = sha256(&mismatched.answers[&url]);
    assert_eq!(
        format!("{e:#}"),
        format!(
            "tofu 1.12.0: the archive {url} has the SHA-256 {received}, and its release publishes {}; nothing of it is kept or run",
            "e".repeat(64)
        )
    );
    let missing = binaries(data.path(), Arc::new(release(EXE, None)))
        .configured(Some(&tofu("9.9.9")), &NoRunner)
        .await
        .unwrap_err();
    let (_, sums, _) = urls("tofu", SOURCE, "9.9.9", "linux_amd64");
    assert!(
        format!("{missing:#}").starts_with(&format!("tofu 9.9.9: downloading {sums} failed: ")),
        "{missing:#}"
    );
    // an archive whose executable is not the bundle's
    let other = binaries(data.path(), Arc::new(release(b"another build", None)));
    let recorded = IacBinary {
        binary: "tofu".into(),
        version: "1.12.0".into(),
        checksum: sha256(EXE),
    };
    let e = other.exact("d1", &recorded).await.unwrap_err();
    assert!(
        format!("{e:#}")
            .starts_with("the bundle d1 runs tofu 1.12.0 whose executable has the SHA-256")
    );
    assert_eq!(files(data.path()), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn a_kept_executable_whose_bytes_changed_is_downloaded_again() {
    let data = tempfile::tempdir().unwrap();
    let source = Arc::new(release(EXE, None));
    let binaries = binaries(data.path(), source.clone());
    let kept = binaries
        .configured(Some(&tofu("1.12.0")), &NoRunner)
        .await
        .unwrap();
    std::fs::write(&kept.path, b"tampered").unwrap();
    let exact = binaries.exact("d1", &kept.iac).await.unwrap();
    assert!(matches!(exact.got, Got::Downloaded { .. }));
    assert_eq!(std::fs::read(&exact.path).unwrap(), EXE);
    std::fs::write(&kept.path, b"tampered").unwrap();
    let configured = binaries
        .configured(Some(&tofu("1.12.0")), &NoRunner)
        .await
        .unwrap();
    assert!(matches!(configured.got, Got::Downloaded { .. }));
    assert_eq!(files(data.path()), vec![kept.path]);
}

/// A repairs a damaged kept copy and is held right after its mismatch
/// decision (its next step is the fetch) while B repairs it too: the
/// damaged copy is never unlinked, only replaced, so A cannot remove
/// what B renamed there and B then runs.
#[tokio::test]
async fn a_repair_never_removes_the_copy_another_execution_just_verified() {
    let data = tempfile::tempdir().unwrap();
    let (a_source, b_source) = (Arc::new(release(EXE, None)), Arc::new(release(EXE, None)));
    let kept = binaries(data.path(), b_source.clone())
        .configured(Some(&tofu("1.12.0")), &NoRunner)
        .await
        .unwrap();
    std::fs::write(&kept.path, b"damaged").unwrap();
    a_source.held.send_replace(true);
    let a = {
        let (binaries, iac) = (binaries(data.path(), a_source.clone()), kept.iac.clone());
        tokio::spawn(async move { binaries.exact("d1", &iac).await })
    };
    let _ = a_source.fetches.subscribe().wait_for(|n| *n == 1).await;
    assert_eq!(std::fs::read(&kept.path).unwrap(), b"damaged");
    let b = binaries(data.path(), b_source)
        .exact("d1", &kept.iac)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&b.path).unwrap(), EXE);
    a_source.held.send_replace(false);
    let a = a.await.unwrap().unwrap();
    assert_eq!(std::fs::read(&a.path).unwrap(), EXE);
    assert_eq!(std::fs::read(&b.path).unwrap(), EXE);
    assert_eq!(files(data.path()), vec![kept.path]);
}

/// Two executions in separate processes: each its own resolver on the
/// same data, both downloading while the source holds its answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn executions_keeping_one_version_at_once_run_verified_bytes_and_keep_one() {
    let data = tempfile::tempdir().unwrap();
    let source = Arc::new(release(EXE, None));
    source.held.send_replace(true);
    let run = |source: Arc<Source>| {
        let binaries = binaries(data.path(), source);
        tokio::spawn(async move {
            let got = binaries
                .configured(Some(&tofu("1.12.0")), &NoRunner)
                .await?;
            anyhow::Ok((std::fs::read(&got.path)?, got.path))
        })
    };
    let (a, b) = (run(source.clone()), run(source.clone()));
    let _ = source.fetches.subscribe().wait_for(|n| *n == 2).await;
    source.held.send_replace(false);
    let (a, b) = (a.await.unwrap().unwrap(), b.await.unwrap().unwrap());
    assert_eq!((a.0.as_slice(), b.0.as_slice()), (EXE, EXE));
    assert_eq!(a.1, b.1);
    assert_eq!(files(data.path()), vec![a.1]);
}

/// A shipped `tofu` that cannot say its version (a shim that knows none
/// outside its project): every command but `version` is unreachable.
struct Mute;

#[async_trait]
impl IacRunner for Mute {
    async fn apply(&self, _: &ApplyRequest) -> anyhow::Result<Logged<StackOutput>> {
        unreachable!()
    }
    async fn destroy(&self, _: &ApplyRequest) -> anyhow::Result<String> {
        unreachable!()
    }
    async fn state(&self, _: &str, _: &str, _: &str) -> anyhow::Result<Vec<String>> {
        unreachable!()
    }
    async fn outside(
        &self,
        _: &ApplyRequest,
        _: &[crate::providers::Labelled],
    ) -> anyhow::Result<Vec<crate::staging::Outside>> {
        unreachable!()
    }
    async fn version(&self, _: &str) -> anyhow::Result<String> {
        bail!("version failed")
    }
    async fn remove_state(&self, _: &str) -> anyhow::Result<()> {
        unreachable!()
    }
}

/// A shipped `tofu` whose `version` fails stands aside for a named
/// version, which is downloaded; with none named its failure is the error.
#[tokio::test]
async fn a_shipped_tofu_that_cannot_say_its_version_gives_way_to_the_named_one() {
    let data = tempfile::tempdir().unwrap();
    let shipped = data.path().join("tofu");
    std::fs::write(&shipped, b"#!/bin/sh\nexit 1\n").unwrap();
    let binaries = Binaries {
        shipped: Some(shipped.clone()),
        ..binaries(data.path(), Arc::new(release(EXE, None)))
    };
    let got = binaries
        .configured(Some(&tofu("1.12.0")), &Mute)
        .await
        .unwrap();
    assert!(matches!(got.got, Got::Downloaded { .. }));
    assert_eq!(
        got.path,
        data.path().join("iac/tofu/1.12.0").join(sha256(EXE))
    );
    let err = binaries.configured(None, &Mute).await.unwrap_err();
    let said = format!("{err:#}");
    assert!(
        said.contains(&format!(
            "asking the shipped tofu {} its version",
            shipped.display()
        )) && said.contains("version failed"),
        "{said}"
    );
}
