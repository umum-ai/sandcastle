//! The OpenTofu of a version (PRD §9.2): the default binary, or a release
//! downloaded from the instance's release source, verified against the
//! release's `SHA256SUMS` before anything of it is unpacked or run, and cached
//! at `<cache>/<version>/` (`tofu` and `tofu.sha256`, the SHA-256 of the
//! binary), published by one rename only once verified. A cached binary is
//! checked against its record before every use.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::{Failure, Tofu, archive_name, sums_name};

/// The name of OpenTofu's binary, as a bundle and a result record it
/// (whatever the file name of the executable).
pub const TOFU: &str = "tofu";
/// The binaries sandcastle runs (`iac.binary`).
pub const BINARIES: &[&str] = &[TOFU];

/// The record of a cached binary's SHA-256, beside it.
const RECORD: &str = "tofu.sha256";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// The longest a whole download (sums and archive) may take; a read that
/// stalls is cut after at most [`READ_STALL`], so it ends within both.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const READ_STALL: Duration = Duration::from_secs(60);

/// An error naming the key when `binary` is not one sandcastle runs.
pub fn check_binary(binary: &str) -> Result<(), String> {
    match BINARIES.contains(&binary) {
        true => Ok(()),
        false => Err(format!(
            "iac.binary: {binary:?} is not supported: only tofu"
        )),
    }
}

/// An error naming the key when `version` is not a release version:
/// `X.Y.Z` with an optional `-prerelease` of `[0-9A-Za-z.]`. It reaches URLs
/// and paths, so nothing else passes.
pub fn check_version(version: &str) -> Result<(), String> {
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let numbers: Vec<&str> = core.split('.').collect();
    let ok = numbers.len() == 3
        && numbers
            .iter()
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        && pre.is_none_or(|pre| {
            !pre.is_empty() && pre.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')
        });
    match ok {
        true => Ok(()),
        false => Err(format!(
            "iac.version: {version:?} is not a release version (X.Y.Z, optionally -prerelease)"
        )),
    }
}

/// Where a resolved binary came from.
#[derive(Debug, Clone, PartialEq)]
pub enum Origin {
    /// The instance's own binary (`SANDCASTLE_TOFU`).
    Default,
    /// The IaC cache, verified against its record.
    Cache,
    /// Downloaded now: the archive's URL and SHA-256 (equal to its sums entry).
    Download { url: String, sha256: String },
}

/// The binary a run uses.
pub struct Resolved {
    pub tofu: Tofu,
    pub version: String,
    pub origin: Origin,
}

impl Resolved {
    /// One line for the converge log: binary, version, origin and path.
    pub fn describe(&self) -> String {
        let path = self.tofu.path();
        let origin = match &self.origin {
            Origin::Default => format!("the default binary {path}"),
            Origin::Cache => format!("cached {path}, verified"),
            Origin::Download { url, sha256 } => format!(
                "downloaded {url}, archive SHA-256 {sha256} verified against its SHA256SUMS \
                 entry; cached {path}"
            ),
        };
        format!("{TOFU} {}: {origin}", self.version)
    }
}

fn sha256_hex(bytes: impl AsRef<[u8]>) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn file_sha256(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// The error chain of `e` on one line.
fn chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(next) = source {
        text.push_str(&format!(": {next}"));
        source = next.source();
    }
    text
}

impl Tofu {
    /// The OpenTofu of `version` (`None`: this default binary). The default
    /// binary also serves its own version, with no request; any other is
    /// taken from `cache` (verified) or downloaded from `source()`, the
    /// release source's base URL now. Every failure names the version.
    pub fn resolve(
        &self,
        version: Option<&str>,
        cache: &Path,
        source: &dyn Fn() -> String,
    ) -> Result<Resolved, Failure> {
        self.resolve_within(version, cache, source, DOWNLOAD_TIMEOUT)
    }

    /// [`Tofu::resolve`] with a download limited to `limit`.
    fn resolve_within(
        &self,
        version: Option<&str>,
        cache: &Path,
        source: &dyn Fn() -> String,
        limit: Duration,
    ) -> Result<Resolved, Failure> {
        let default = self.version()?;
        let version = match version {
            Some(version) if version != default => version,
            _ => {
                return Ok(Resolved {
                    tofu: self.clone(),
                    version: default,
                    origin: Origin::Default,
                });
            }
        };
        let failed = |cause: String| Failure {
            message: format!("tofu {version}: {cause}"),
            excerpt: String::new(),
            output: String::new(),
        };
        check_version(version).map_err(failed)?;
        let dir = cache.join(version);
        let origin = match dir.exists() {
            true => Origin::Cache,
            false => self
                .download(version, cache, &source(), limit)
                .map_err(failed)?,
        };
        // Verified against its record before `version` is asked of it; it
        // must also be the version it was taken for.
        let tofu = self.cached(version, dir);
        let reported = tofu.version()?;
        if reported != version {
            return Err(failed(format!(
                "the binary {} reports version {reported}",
                tofu.path()
            )));
        }
        Ok(Resolved {
            tofu,
            version: version.to_string(),
            origin,
        })
    }

    /// Downloads release `version` from `base` into a private directory of
    /// `cache`, verifies it and publishes it as `<cache>/<version>`; the
    /// origin to report. A concurrent publisher that came first wins.
    fn download(
        &self,
        version: &str,
        cache: &Path,
        base: &str,
        limit: Duration,
    ) -> Result<Origin, String> {
        let base = base.trim_end_matches('/');
        let archive = archive_name(version);
        let deadline = Instant::now() + limit;
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(|e| chain(&e))?;
        let get = |file: &str| {
            let url = format!("{base}/v{version}/{file}");
            let left = deadline.saturating_duration_since(Instant::now());
            // The client's timeout bounds each read, not the whole body.
            let request = client.get(&url).timeout(left.min(READ_STALL));
            let response = request.send().map_err(|e| {
                format!(
                    "the release source {base} could not be reached: {}",
                    chain(&e)
                )
            })?;
            match response.status().is_success() {
                true => Ok((url, response)),
                false => Err(format!("{url} answered {}", response.status())),
            }
        };
        let sums_file = sums_name(version);
        // The body of `response`, read before the deadline.
        let body = |url: &str, mut response: reqwest::blocking::Response| {
            let mut bytes = Vec::new();
            let mut buf = vec![0; 1 << 16];
            let late = || format!("downloading {url}: not done within {limit:?}");
            loop {
                if Instant::now() > deadline {
                    return Err(late());
                }
                let n = response
                    .read(&mut buf)
                    .map_err(|e| match Instant::now() > deadline {
                        true => late(),
                        false => format!("downloading {url}: {}", chain(&e)),
                    })?;
                if n == 0 {
                    return Ok(bytes);
                }
                bytes.extend_from_slice(&buf[..n]);
            }
        };
        let (sums_url, sums) = get(&sums_file)?;
        let sums = String::from_utf8_lossy(&body(&sums_url, sums)?).into_owned();
        let want = sums
            .lines()
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                Some((words.next()?, words.next()?.trim_start_matches('*')))
            })
            .find(|(_, file)| *file == archive)
            .map(|(digest, _)| digest.to_ascii_lowercase())
            .ok_or_else(|| format!("{sums_file} has no entry for {archive}"))?;

        std::fs::create_dir_all(cache).map_err(|e| format!("create {}: {e}", cache.display()))?;
        let tmp = Private::new(cache, version)?;
        let (url, response) = get(&archive)?;
        eprintln!("iac: downloading {url}");
        (self.spawned)("download", None);
        let bytes = body(&url, response)?;
        let got = sha256_hex(&bytes);
        if got != want {
            return Err(format!(
                "checksum mismatch: {archive} has SHA-256 {got}, its {sums_file} entry says {want}"
            ));
        }
        // Verified: only now is anything of it unpacked.
        let binary = tmp.0.join("tofu");
        unpack_tofu(&bytes, &binary).map_err(|e| format!("unpack {archive}: {e}"))?;
        let sha = file_sha256(&binary).map_err(|e| format!("hash {}: {e}", binary.display()))?;
        std::fs::write(tmp.0.join(RECORD), format!("{sha}\n"))
            .map_err(|e| format!("write the record: {e}"))?;
        let dir = cache.join(version);
        // rename(2) fails onto a non-empty directory: who published first wins.
        if std::fs::rename(&tmp.0, &dir).is_err() && !dir.join(RECORD).exists() {
            return Err(format!("cannot publish {} into the cache", dir.display()));
        }
        Ok(Origin::Download { url, sha256: got })
    }
}

/// Checks the cached binary of `dir` against its recorded SHA-256.
pub(crate) fn verify(dir: &Path) -> Result<(), String> {
    let binary = dir.join("tofu");
    let corrupted =
        |why: String| format!("the cached binary {} is corrupted: {why}", binary.display());
    let recorded = std::fs::read_to_string(dir.join(RECORD))
        .map_err(|e| corrupted(format!("no record of its SHA-256 ({e})")))?;
    let got = file_sha256(&binary).map_err(|e| corrupted(e.to_string()))?;
    match got == recorded.trim() {
        true => Ok(()),
        false => Err(corrupted(format!(
            "its SHA-256 is {got}, recorded {}",
            recorded.trim()
        ))),
    }
}

/// Writes the archive's `tofu` (and nothing else of it) to `dest`, executable.
fn unpack_tofu(archive: &[u8], dest: &Path) -> std::io::Result<()> {
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        if path.strip_prefix(".").unwrap_or(&path) != Path::new("tofu")
            || !entry.header().entry_type().is_file()
        {
            continue;
        }
        let mut file = std::fs::File::create(dest)?;
        std::io::copy(&mut entry, &mut file)?;
        file.flush()?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o755))?;
        return Ok(());
    }
    Err(std::io::Error::other("the archive holds no tofu"))
}

/// A private directory of the cache (`.tmp-<version>-<pid>-<n>`), removed
/// when dropped unless it was published (renamed away). Its name holds a
/// `.` first, so it is never taken for a version.
struct Private(PathBuf);

impl Private {
    fn new(cache: &Path, version: &str) -> Result<Private, String> {
        sweep(cache);
        for n in 0..1000 {
            let dir = cache.join(format!(".tmp-{version}-{}-{n}", std::process::id()));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(Private(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("create {}: {e}", dir.display())),
            }
        }
        Err(format!("no private directory free in {}", cache.display()))
    }
}

/// Removes the private directories of downloads whose process is gone (a
/// download killed midway): never used, only in the way.
fn sweep(cache: &Path) {
    let Ok(entries) = std::fs::read_dir(cache) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix(".tmp-") else {
            continue;
        };
        let pid = rest.rsplit('-').nth(1).unwrap_or_default();
        if !pid.is_empty() && !Path::new("/proc").join(pid).exists() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        for good in [
            "1.12.13",
            "1.13.11",
            "10.0.0",
            "1.6.0-beta1",
            "9.9.8-synthetic",
            "1.0.0-rc.1",
        ] {
            assert!(check_version(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "1.12",
            "1.12.13.1",
            "v1.12.13",
            "1.12.x",
            "1.12.13-",
            "1.12.13-a/b",
            "../1.2.3",
            "1.2.3 ",
            "1..3",
            "1.2.3-a-b",
            "1.2.3\n",
        ] {
            let error = check_version(bad).unwrap_err();
            assert!(error.starts_with("iac.version"), "{bad}: {error}");
        }
        assert!(check_binary("tofu").is_ok());
        assert!(
            check_binary("terraform")
                .unwrap_err()
                .starts_with("iac.binary")
        );
    }

    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        for (name, bytes) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, name, *bytes).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn only_tofu_is_unpacked_and_a_change_is_seen() {
        let dir = std::env::temp_dir().join(format!("sandcastle-release-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("1.0.0")).unwrap();
        let bytes = archive(&[("LICENSE", b"l"), ("tofu", b"#!/bin/sh\n")]);
        let binary = dir.join("1.0.0/tofu");
        unpack_tofu(&bytes, &binary).unwrap();
        assert_eq!(std::fs::read(&binary).unwrap(), b"#!/bin/sh\n");
        assert!(!dir.join("1.0.0/LICENSE").exists());
        assert!(unpack_tofu(&archive(&[("bin/tofu", b"x")]), &dir.join("x")).is_err());
        let sha = file_sha256(&binary).unwrap();
        std::fs::write(dir.join("1.0.0").join(RECORD), format!("{sha}\n")).unwrap();
        assert!(verify(&dir.join("1.0.0")).is_ok());
        std::fs::write(&binary, b"#!/bin/sh\nexit 0\n").unwrap();
        assert!(
            verify(&dir.join("1.0.0"))
                .unwrap_err()
                .contains("corrupted")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The resolver against the fake release server: no request for the
    /// default version; a download verified and cached once; a mismatch, an
    /// unreachable source and an altered cache fail naming the version and
    /// leave nothing published.
    #[test]
    fn resolves_against_the_fake_release_server() {
        use crate::fake::{MISMATCH, SYNTHETIC};
        let dir = std::env::temp_dir().join(format!("sandcastle-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let default = dir.join("default-tofu");
        std::fs::write(
            &default,
            "#!/bin/sh\necho '{\"terraform_version\":\"1.13.11\"}'\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&default, std::fs::Permissions::from_mode(0o755)).unwrap();
        let tofu = Tofu {
            binary: default.to_string_lossy().into_owned(),
            plugin_cache: dir.clone(),
            spawned: |_, _| {},
            cached: None,
        };

        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", std_listener.local_addr().unwrap());
        let own = dir.join("releases");
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
                    crate::fake::serve(&own, &[], listener, || Ok(ready_tx.send(())?))
                        .await
                        .unwrap();
                })
        });
        ready_rx.recv().unwrap();
        let counts = || -> serde_json::Value {
            reqwest::blocking::get(format!("{base}/counts"))
                .unwrap()
                .json()
                .unwrap()
        };
        let cache = dir.join("cache");
        let source = || base.clone();

        let run = tofu.resolve(None, &cache, &source).unwrap();
        assert_eq!(
            (run.version.as_str(), &run.origin),
            ("1.13.11", &Origin::Default)
        );
        let run = tofu.resolve(Some("1.13.11"), &cache, &source).unwrap();
        assert_eq!(run.origin, Origin::Default);
        assert_eq!(counts(), serde_json::json!({}));

        let run = tofu.resolve(Some(SYNTHETIC), &cache, &source).unwrap();
        assert!(
            matches!(run.origin, Origin::Download { .. }),
            "{}",
            run.describe()
        );
        assert_eq!(
            run.tofu.binary,
            cache.join(SYNTHETIC).join("tofu").to_string_lossy()
        );
        let held = tofu.resolve(Some(SYNTHETIC), &cache, &source).unwrap();
        assert_eq!(held.origin, Origin::Cache);
        assert_eq!(counts()[SYNTHETIC], 2);

        let error = tofu.resolve(Some(MISMATCH), &cache, &source).err().unwrap();
        assert!(error.message.contains(MISMATCH), "{}", error.message);
        assert!(
            error.message.contains("checksum mismatch"),
            "{}",
            error.message
        );
        let unreachable = || "http://127.0.0.1:1".to_string();
        let error = tofu
            .resolve(Some("1.12.13"), &cache, &unreachable)
            .err()
            .unwrap();
        assert!(error.message.contains("tofu 1.12.13"), "{}", error.message);
        assert!(
            error.message.contains("could not be reached"),
            "{}",
            error.message
        );
        let error = tofu.resolve(Some("1.2"), &cache, &source).err().unwrap();
        assert!(error.message.contains("iac.version"), "{}", error.message);
        let mut published: Vec<_> = std::fs::read_dir(&cache)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        published.sort();
        assert_eq!(published, [SYNTHETIC], "nothing else, no private directory");

        let binary = cache.join(SYNTHETIC).join("tofu");
        let mut altered = std::fs::read(&binary).unwrap();
        altered.extend(b"\n");
        std::fs::write(&binary, altered).unwrap();
        // A runner resolved before the change spawns nothing of it.
        let error = held
            .tofu
            .apply(&dir, &Default::default(), &mut false)
            .err()
            .unwrap();
        assert!(error.message.contains(SYNTHETIC), "{}", error.message);
        assert!(error.message.contains("corrupted"), "{}", error.message);
        let error = tofu
            .resolve(Some(SYNTHETIC), &cache, &source)
            .err()
            .unwrap();
        assert!(error.message.contains(SYNTHETIC), "{}", error.message);
        assert!(error.message.contains("corrupted"), "{}", error.message);
        assert_eq!(counts()[SYNTHETIC], 2, "no download instead");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An archive that keeps arriving, each read within the stall limit,
    /// past the whole download's limit fails naming the version, and
    /// nothing is published.
    #[test]
    fn a_slow_download_ends_at_its_deadline() {
        use std::io::{BufRead, BufReader};
        let dir = std::env::temp_dir().join(format!("sandcastle-slow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                std::thread::spawn(move || {
                    let mut request = String::new();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    reader.read_line(&mut request).unwrap();
                    while reader.read_line(&mut String::new()).unwrap() > 2 {}
                    if request.contains("SHA256SUMS") {
                        let sums = format!("{}  {}\n", "0".repeat(64), archive_name("1.2.3"));
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{sums}",
                            sums.len()
                        );
                        return;
                    }
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-length: 100000\r\n\r\n");
                    while stream.write_all(b"x").and_then(|_| stream.flush()).is_ok() {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                });
            }
        });
        let tofu = Tofu {
            binary: "/nonexistent".into(),
            plugin_cache: dir.clone(),
            spawned: |_, _| {},
            cached: None,
        };
        let cache = dir.join("cache");
        let started = Instant::now();
        let error = tofu
            .download("1.2.3", &cache, &base, Duration::from_millis(400))
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(3), "{error}");
        assert!(error.contains("not done within"), "{error}");
        let error = format!("tofu 1.2.3: {error}");
        assert!(error.contains("1.2.3"));
        assert_eq!(
            std::fs::read_dir(&cache).unwrap().count(),
            0,
            "nothing published"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
