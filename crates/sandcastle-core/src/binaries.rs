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
//! - In a run each of its two fetches is a download asked again after a fault
//!   that may pass ([`crate::again`]). Any other (`sandcastle import`'s) is
//!   one request, failed when it has not ended within [`FETCH_BOUND`].

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, bail, ensure};
use sha2::{Digest, Sha256};

use crate::{
    again,
    bundles::{IacBinary, hex},
    clock::Clock,
    config::Iac,
    providers::{Fetch, IacRunner},
};

/// `OpenTofu`'s official releases: `<source>/v<version>/<file>`.
pub const OFFICIAL: &str = "https://github.com/opentofu/opentofu/releases/download";

/// `HashiCorp`'s releases of Terraform: `<source>/<version>/<file>`.
pub const TERRAFORM_OFFICIAL: &str = "https://releases.hashicorp.com/terraform";

/// How long one fetch of the release source may take outside a run.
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
    /// binary is verified); else a kept one; else downloaded. A shipped
    /// `tofu` whose `version` fails is one that does not report the named
    /// version.
    ///
    /// # Errors
    ///
    /// When a binary must be kept or downloaded and that fails, or, with no
    /// version named, the shipped `tofu`'s `version` fails.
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
            // one whose `version` fails does not report the named version: that
            // one is kept or downloaded; with none named, no binary is left
            let reported = match runner.version(&at).await {
                Ok(reported) => Some(reported),
                Err(e) if version.is_none() => {
                    return Err(e.context(format!("asking the shipped tofu {at} its version")));
                }
                Err(_) => None,
            };
            if let Some(reported) = reported.filter(|r| version.is_none_or(|v| v == r)) {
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
        let what = format!("{binary} {version}: downloading {url} failed");
        let got = again::download(&what, || self.fetch.get(url));
        if again::in_run() {
            return got.await;
        }
        tokio::select! {
            biased;
            got = got => got,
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
mod tests;
