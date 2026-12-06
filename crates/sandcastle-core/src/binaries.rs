//! The `IaC` binary an execution runs (PRD §9.2, `docs/bundles.md`): the
//! shipped `tofu`, a binary kept in the instance's data, or one downloaded
//! from the release source, verified, then kept.
//!
//! - A download comes from the binary's release source, laid out as its
//!   publisher lays it out ([`urls`]): `OpenTofu`'s `iac_releases`, `HashiCorp`'s
//!   `terraform_releases`. It is verified as an archive against the SHA-256
//!   its release publishes in `<binary>_<version>_SHA256SUMS`; only then is
//!   the executable taken out of the zip and kept.
//! - The shipped `tofu` stands in only for `tofu`: a Terraform release is
//!   always kept or downloaded, whatever version the shipped `tofu` reports.
//! - A binary's checksum (in a bundle, in a reuse event) is the SHA-256 of
//!   the executable that runs. A kept one lives at
//!   `<dir>/<binary>/<version>/<checksum>`, written under another name and
//!   renamed there: executions in other processes that keep the same
//!   version at once rename the same bytes onto the same name, so none runs
//!   or keeps a partial file and one stays. It runs only while its bytes
//!   still hash to its name; one that does not is never run: the version is
//!   downloaded again and its verified bytes renamed over it (never
//!   unlinked, which could remove what another execution just renamed
//!   there).
//! - Each fetch is bounded on the injected clock: one with no answer within
//!   [`FETCH_BOUND`] fails as a source that does not answer, and holds
//!   nothing the next execution waits for.

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, bail, ensure};
use sha2::{Digest, Sha256};

use crate::{
    bundles::{IacBinary, hex},
    clock::Clock,
    config::Iac,
    providers::{Fetch, IacRunner},
};

/// `OpenTofu`'s official releases: `<source>/v<version>/<file>`.
pub const OFFICIAL: &str = "https://github.com/opentofu/opentofu/releases/download";

/// `HashiCorp`'s releases of Terraform: `<source>/<version>/<file>`.
pub const TERRAFORM_OFFICIAL: &str = "https://releases.hashicorp.com/terraform";

/// How long one fetch of the release source may go without its answer.
pub const FETCH_BOUND: Duration = Duration::from_secs(120);

pub struct Binaries {
    /// Where kept binaries live (`<data>/iac` on the local adapter).
    pub dir: PathBuf,
    /// `OpenTofu`'s release source (the instance setting `iac_releases`;
    /// [`OFFICIAL`] by default).
    pub source: String,
    /// Terraform's release source (the instance setting
    /// `terraform_releases`; [`TERRAFORM_OFFICIAL`] by default).
    pub terraform_source: String,
    /// `<os>_<arch>` as both publishers' archives name it ([`platform`]).
    pub platform: String,
    /// The shipped `tofu`: the one the instance finds; `None` when it finds
    /// none.
    pub shipped: Option<PathBuf>,
    pub fetch: Arc<dyn Fetch>,
    pub clock: Arc<dyn Clock>,
}

/// How a binary was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Got {
    Shipped,
    Kept,
    /// Downloaded from `url`, whose archive's published SHA-256 is
    /// `published`.
    Downloaded {
        url: String,
        published: String,
    },
}

/// A verified executable: what the bundle records of it, its path, how it
/// was found.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub iac: IacBinary,
    pub path: PathBuf,
    pub got: Got,
}

impl Binaries {
    /// The binary the config's `iac` names, for a new apply: the shipped
    /// `tofu` when there is no `iac` or it names `tofu` at the version the
    /// shipped one reports (never for `terraform`) (asking it is the only command run before the
    /// binary is verified); else a kept one; else downloaded.
    ///
    /// # Errors
    ///
    /// When a binary must be kept or downloaded and that fails, or the binary
    /// reports a version that cannot be read.
    pub async fn configured(
        &self,
        iac: Option<&Iac>,
        runner: &dyn IacRunner,
    ) -> anyhow::Result<Resolved> {
        let (binary, version) = iac.map_or(("tofu", None), |i| {
            (i.binary.as_str(), Some(i.version.as_str()))
        });
        supported(binary)?;
        if let Some(shipped) = self.shipped.as_ref().filter(|_| binary == "tofu") {
            let at = shipped.display().to_string();
            let reported = runner
                .version(&at)
                .await
                .with_context(|| format!("asking the shipped tofu {at} its version"))?;
            if version.is_none_or(|v| v == reported) {
                return Ok(Resolved {
                    iac: IacBinary {
                        binary: binary.into(),
                        version: reported,
                        checksum: sha256_file(shipped)?,
                    },
                    path: shipped.clone(),
                    got: Got::Shipped,
                });
            }
        }
        let version =
            version.context("no tofu is found on this host, and the config names no iac")?;
        let dir = self.dir.join(binary).join(version);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries.collect::<Result<Vec<_>, _>>()?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", dir.display())),
        };
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_checksum(&name)
                && let Some(kept) = self.kept(binary, version, &name)?
            {
                return Ok(kept);
            }
        }
        self.download(binary, version, None).await
    }

    /// Exactly the binary a bundle (`digest`) recorded: the shipped `tofu`,
    /// for a bundle of `tofu`, when its bytes hash to the bundle's checksum; else the kept one of
    /// that checksum; else its version downloaded, whose executable must
    /// hash to it.
    ///
    /// # Errors
    ///
    /// When no kept binary matches the checksum and the download fails, or the
    /// executable does not hash to the checksum.
    pub async fn exact(&self, digest: &str, iac: &IacBinary) -> anyhow::Result<Resolved> {
        let IacBinary {
            binary,
            version,
            checksum,
        } = iac;
        supported(binary)?;
        if let Some(shipped) = self.shipped.as_ref().filter(|_| binary == "tofu")
            && sha256_file(shipped).ok().as_ref() == Some(checksum)
        {
            return Ok(Resolved {
                iac: iac.clone(),
                path: shipped.clone(),
                got: Got::Shipped,
            });
        }
        if let Some(kept) = self.kept(binary, version, checksum)? {
            return Ok(kept);
        }
        self.download(binary, version, Some((digest, checksum)))
            .await
    }

    /// The kept executable `<binary>/<version>/<checksum>` while its bytes
    /// hash to its name; one that does not is left for the download to
    /// replace.
    fn kept(
        &self,
        binary: &str,
        version: &str,
        checksum: &str,
    ) -> anyhow::Result<Option<Resolved>> {
        let path = self.dir.join(binary).join(version).join(checksum);
        match sha256_file(&path) {
            Ok(found) if found == checksum => Ok(Some(Resolved {
                iac: IacBinary {
                    binary: binary.into(),
                    version: version.into(),
                    checksum: checksum.into(),
                },
                path,
                got: Got::Kept,
            })),
            // Not removed: another execution may have just renamed verified
            // bytes onto this name, and an unlink would take them from it.
            // The download renames the verified ones over these.
            Ok(_) => Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Downloads `version`, verifies its archive against the published
    /// checksum (and, for a bundle, its executable against the bundle's),
    /// and keeps the executable; nothing is written before both hold.
    async fn download(
        &self,
        binary: &str,
        version: &str,
        bundle: Option<(&str, &str)>,
    ) -> anyhow::Result<Resolved> {
        let source = match binary {
            "terraform" => &self.terraform_source,
            _ => &self.source,
        };
        let (url, sums_url, file) = urls(binary, source, version, &self.platform);
        let sums = self.get(binary, version, &sums_url).await?;
        let published = published(&String::from_utf8_lossy(&sums), &file).with_context(|| {
            format!("{binary} {version}: {sums_url} lists no SHA-256 of {file}")
        })?;
        let archive = self.get(binary, version, &url).await?;
        let received = sha256(&archive);
        ensure!(
            received == published,
            "{binary} {version}: the archive {url} has the SHA-256 {received}, and its release publishes {published}; nothing of it is kept or run"
        );
        let exe = unzip(&archive, binary)
            .with_context(|| format!("{binary} {version}: reading {url}"))?;
        let checksum = sha256(&exe);
        if let Some((digest, recorded)) = bundle {
            ensure!(
                checksum == recorded,
                "the bundle {digest} runs {binary} {version} whose executable has the SHA-256 {recorded}; the executable of {url} has the SHA-256 {checksum}, and is not run"
            );
        }
        let dir = self.dir.join(binary).join(version);
        let path = keep(&dir, &checksum, &exe)?;
        Ok(Resolved {
            iac: IacBinary {
                binary: binary.into(),
                version: version.into(),
                checksum,
            },
            path,
            got: Got::Downloaded { url, published },
        })
    }

    async fn get(&self, binary: &str, version: &str, url: &str) -> anyhow::Result<Vec<u8>> {
        tokio::select! {
            biased;
            got = self.fetch.get(url) => {
                got.with_context(|| format!("{binary} {version}: downloading {url} failed"))
            }
            () = self.clock.sleep(FETCH_BOUND) => bail!(
                "{binary} {version}: {url} did not answer within {}s",
                FETCH_BOUND.as_secs()
            ),
        }
    }
}

fn supported(binary: &str) -> anyhow::Result<()> {
    match binary {
        "tofu" | "terraform" => Ok(()),
        other => bail!("{other} is not an IaC binary Sandcastle runs"),
    }
}

/// `<os>_<arch>` of this host as `OpenTofu`'s and `HashiCorp`'s archives name it.
#[must_use]
pub fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        arch => arch,
    };
    format!("{os}_{arch}")
}

/// The archive's URL, its release's `SHA256SUMS` URL and the archive's file
/// name of `binary` under `source`.
///
/// They are laid out as its publisher lays them out: `OpenTofu`'s under
/// `v<version>/`, `HashiCorp`'s (`terraform`) under `<version>/`.
#[must_use]
pub fn urls(binary: &str, source: &str, version: &str, platform: &str) -> (String, String, String) {
    let tag = match binary {
        "terraform" => version.to_owned(),
        _ => format!("v{version}"),
    };
    let base = format!("{}/{tag}", source.trim_end_matches('/'));
    let file = format!("{binary}_{version}_{platform}.zip");
    (
        format!("{base}/{file}"),
        format!("{base}/{binary}_{version}_SHA256SUMS"),
        file,
    )
}

/// The SHA-256 a `SHA256SUMS` file (`<hex>  <file>` a line, as `sha256sum`
/// prints it) publishes for `file`.
#[must_use]
pub fn published(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (sum, name) = line.split_once(char::is_whitespace)?;
        let name = name.trim_start().trim_start_matches('*');
        (name == file && is_checksum(&sum.to_ascii_lowercase())).then(|| sum.to_ascii_lowercase())
    })
}

#[must_use]
pub fn sha256(bytes: &[u8]) -> String {
    hex::encode(&Sha256::digest(bytes))
}

/// The SHA-256 of the file at `path`, as hex.
///
/// # Errors
///
/// When the file cannot be read.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    Ok(sha256(&std::fs::read(path)?))
}

fn is_checksum(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Writes `bytes` as the executable `<dir>/<checksum>`: under a name of its
/// own first, then renamed, so that no other process sees it partial.
fn keep(dir: &Path, checksum: &str, bytes: &[u8]) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let partial = dir.join(format!(".{}.partial", crate::builds::attempt_id()?));
    let path = dir.join(checksum);
    let written = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o755);
        options.open(&partial)?.write_all(bytes)?;
        std::fs::rename(&partial, &path)
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&partial);
        return Err(e).with_context(|| format!("keeping {}", path.display()));
    }
    Ok(path)
}

/// The file `name` of a zip archive, read through its central directory.
///
/// An archive that writes sizes after the data, as Go's does, has none in the
/// local header. The file is stored or deflated. The archive was verified
/// before.
///
/// # Errors
///
/// When the archive is truncated, holds no file `name`, or compresses it with a
/// method that is not read.
pub fn unzip(archive: &[u8], name: &str) -> anyhow::Result<Vec<u8>> {
    let u16_at = |at: usize| {
        archive
            .get(at..at + 2)
            .map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])))
            .context("a truncated zip archive")
    };
    let u32_at = |at: usize| {
        archive
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
            .context("a truncated zip archive")
    };
    // The end record is the last 22 bytes but for a comment of up to 64 KiB.
    let end = (0..=archive.len().saturating_sub(22))
        .rev()
        .take(65_536)
        .find(|&at| archive[at..].starts_with(b"PK\x05\x06"))
        .context("not a zip archive")?;
    let mut at = u32_at(end + 16)?;
    for _ in 0..u16_at(end + 10)? {
        ensure!(
            archive.get(at..at + 4) == Some(b"PK\x01\x02"),
            "a damaged zip archive"
        );
        let (method, size, names) = (u16_at(at + 10)?, u32_at(at + 20)?, u16_at(at + 28)?);
        let (extra, comment, local) = (u16_at(at + 30)?, u16_at(at + 32)?, u32_at(at + 42)?);
        if archive.get(at + 46..at + 46 + names) == Some(name.as_bytes()) {
            ensure!(
                archive.get(local..local + 4) == Some(b"PK\x03\x04"),
                "a damaged zip archive"
            );
            let data = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
            let data = archive
                .get(data..data + size)
                .context("a truncated zip archive")?;
            let mut out = Vec::new();
            match method {
                0 => out.extend_from_slice(data),
                8 => {
                    flate2::read::DeflateDecoder::new(data).read_to_end(&mut out)?;
                }
                m => bail!("{name} is compressed with the method {m}, which is not read"),
            }
            return Ok(out);
        }
        at += 46 + names + extra + comment;
    }
    bail!("the archive holds no file {name}")
}

/// A zip archive of `files` (deflated, executable), as a release publishes
/// one: what the stand's tampered source and the tests serve.
///
/// # Panics
///
/// When writing to memory fails, or the archive or a name is too long for the
/// zip format.
#[must_use]
pub fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for (name, bytes) in files {
        let mut deflate =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        deflate.write_all(bytes).expect("writing to memory");
        let data = deflate.finish().expect("writing to memory");
        let mut crc = flate2::Crc::new();
        crc.update(bytes);
        let len = |n: usize| u32::try_from(n).expect("a small archive").to_le_bytes();
        let name_len = u16::try_from(name.len())
            .expect("a short name")
            .to_le_bytes();
        // version 2.0, no flags, deflate, no time, the CRC, both sizes, the
        // name's length, no extra field
        let mut common = vec![20, 0, 0, 0, 8, 0, 0, 0, 0, 0];
        common.extend(crc.sum().to_le_bytes());
        common.extend(len(data.len()));
        common.extend(len(bytes.len()));
        common.extend(name_len);
        common.extend([0, 0]);
        let offset = len(out.len());
        out.extend(b"PK\x03\x04");
        out.extend(&common);
        out.extend(name.as_bytes());
        out.extend(&data);
        central.extend(b"PK\x01\x02");
        // made by Unix 2.0
        central.extend([20, 3]);
        central.extend(&common);
        // no comment, disk 0, no internal attributes, rwxr-xr-x
        central.extend([0, 0, 0, 0, 0, 0]);
        central.extend((0o100_755_u32 << 16).to_le_bytes());
        central.extend(offset);
        central.extend(name.as_bytes());
    }
    let entries = u16::try_from(files.len()).expect("few files").to_le_bytes();
    let size = u32::try_from(central.len()).expect("a small archive");
    let offset = u32::try_from(out.len()).expect("a small archive");
    out.extend(central);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(entries);
    out.extend(entries);
    out.extend(size.to_le_bytes());
    out.extend(offset.to_le_bytes());
    out.extend([0, 0]);
    out
}

#[cfg(test)]
mod tests {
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
            self.answers.get(url).cloned().with_context(|| {
                format!("HTTP status client error (404 Not Found) for url ({url})")
            })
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
}
