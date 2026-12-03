//! The local adapter (PRD §8, local column): a filesystem store, child-process
//! executions, standalone `buildx` on the local Docker daemon, the `local`
//! state backend and teardown verification by Docker labels.
//!
//! Everything lives under one data directory and carries the key of the
//! owning instance, so several instances share one machine and one daemon.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use sandcastle_core::provider::{
    BuildFailure, BuildRequest, Builder, Conflict, Executor, Inventory, StateBackend, Store,
};

/// The Docker label carrying the owning instance's key, beside `sandcastle=<name>`.
pub const INSTANCE_LABEL: &str = "sandcastle-instance";

/// Filesystem store: one file per key, its generation in `<key>.gen`, writes
/// by atomic rename under an exclusive lock on `<key>.lock`. Keys hold no
/// `.`, so no key is ever one of these side files.
pub struct FsStore {
    root: PathBuf,
}

impl FsStore {
    pub fn new(root: PathBuf) -> FsStore {
        FsStore { root }
    }

    fn path(&self, key: &str) -> Result<PathBuf> {
        if key
            .split('/')
            .any(|part| part.is_empty() || part.contains('.'))
        {
            bail!("invalid store key {key:?}");
        }
        Ok(self.root.join(key))
    }

    fn lock(path: &Path) -> Result<File> {
        std::fs::create_dir_all(path.parent().context("store key without parent")?)?;
        Ok(OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(sibling(path, "lock"))?)
    }
}

fn sibling(path: &Path, extension: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(extension);
    PathBuf::from(name)
}

fn read_generation(path: &Path) -> Result<u64> {
    match std::fs::read_to_string(sibling(path, "gen")) {
        Ok(text) => Ok(text.trim().parse()?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e.into()),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = sibling(path, "tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

impl Store for FsStore {
    fn get(&self, key: &str) -> Result<Option<(Vec<u8>, u64)>> {
        let path = self.path(key)?;
        if !path.exists() {
            return Ok(None);
        }
        let lock = Self::lock(&path)?;
        lock.lock_shared()?;
        let generation = read_generation(&path)?;
        Ok(Some((std::fs::read(&path)?, generation)))
    }

    fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64> {
        let path = self.path(key)?;
        let lock = Self::lock(&path)?;
        lock.lock()?;
        if read_generation(&path)? != if_generation {
            return Err(Conflict.into());
        }
        write_atomic(&path, value)?;
        write_atomic(
            &sibling(&path, "gen"),
            (if_generation + 1).to_string().as_bytes(),
        )?;
        Ok(if_generation + 1)
    }

    fn list(&self, dir: &str) -> Result<Vec<String>> {
        let entries = match std::fs::read_dir(self.path(dir)?) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut keys = Vec::new();
        for entry in entries {
            let entry = entry?;
            let part = entry.file_name().to_string_lossy().into_owned();
            if !part.contains('.') && entry.file_type()?.is_file() {
                keys.push(format!("{dir}/{part}"));
            }
        }
        keys.sort();
        Ok(keys)
    }
}

/// Starts `sandcastle converge` as a child process in its own process group,
/// so it outlives `serve`. Its pid goes to `<run>/converge-<pid>.pid` while it
/// runs, its output to `<logs>/`.
pub struct ChildExecutor {
    pub exe: PathBuf,
    /// Arguments every execution gets after `converge` (data dir, instance, …).
    pub base_args: Vec<String>,
    pub run: PathBuf,
    pub logs: PathBuf,
}

impl Executor for ChildExecutor {
    fn start(&self, args: &[String]) -> Result<()> {
        std::fs::create_dir_all(&self.run)?;
        std::fs::create_dir_all(&self.logs)?;
        let label: Vec<&str> = args
            .iter()
            .map(String::as_str)
            .filter(|arg| !arg.starts_with("--"))
            .collect();
        let log = File::create(self.logs.join(format!("converge-{}.log", label.join("-"))))?;
        let mut child = Command::new(&self.exe)
            .arg("converge")
            .args(&self.base_args)
            .args(args)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .process_group(0)
            .spawn()
            .with_context(|| format!("start {}", self.exe.display()))?;
        let pid_file = self.run.join(format!("converge-{}.pid", child.id()));
        std::fs::write(&pid_file, child.id().to_string())?;
        // Reap it while we live; if we die first, init does.
        std::thread::spawn(move || {
            let _ = child.wait();
            let _ = std::fs::remove_file(pid_file);
        });
        Ok(())
    }
}

/// Standalone `buildx` (`SANDCASTLE_BUILDX`, default `buildx` on PATH),
/// loading into the local Docker daemon; the image is used by its id.
pub struct BuildxBuilder {
    binary: String,
}

impl BuildxBuilder {
    pub fn from_env() -> BuildxBuilder {
        BuildxBuilder {
            binary: std::env::var("SANDCASTLE_BUILDX").unwrap_or_else(|_| "buildx".into()),
        }
    }
}

const BUILD_EXCERPT_LINES: usize = 20;

impl Builder for BuildxBuilder {
    fn build(&self, request: &BuildRequest) -> Result<String, BuildFailure> {
        let iid = sibling(&request.context, "iid");
        let mut command = Command::new(&self.binary);
        command
            .args(["build", "--load", "--progress=plain", "--iidfile"])
            .arg(&iid)
            .arg("--file")
            .arg(request.context.join(&request.dockerfile));
        if let Some(target) = &request.target {
            command.args(["--target", target]);
        }
        let output = command
            .arg(&request.context)
            .output()
            .map_err(|e| BuildFailure {
                message: format!("cannot run {}: {e}", self.binary),
                excerpt: String::new(),
            })?;
        let log = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let excerpt = sandcastle_iac::tail(&log, BUILD_EXCERPT_LINES);
        if !output.status.success() {
            return Err(BuildFailure {
                message: format!("buildx build failed ({})", output.status),
                excerpt,
            });
        }
        std::fs::read_to_string(&iid)
            .map(|id| id.trim().to_string())
            .map_err(|e| BuildFailure {
                message: format!("buildx wrote no image id: {e}"),
                excerpt,
            })
    }
}

/// The `local` backend: state files under one directory.
pub struct LocalState {
    pub root: PathBuf,
}

impl StateBackend for LocalState {
    fn backend(&self, prefix: &str) -> Result<(String, BTreeMap<String, String>)> {
        let dir = self.root.join(prefix);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("terraform.tfstate");
        Ok((
            "local".into(),
            BTreeMap::from([("path".into(), path.to_string_lossy().into_owned())]),
        ))
    }
}

/// Containers of this instance labelled with a staging's name.
pub struct DockerInventory {
    pub instance: String,
}

/// `docker` with arguments; its stdout, or an error with its stderr.
pub fn docker(args: &[&str]) -> Result<String> {
    let output = Command::new("docker")
        .args(args)
        .output()
        .context("run docker")?;
    if !output.status.success() {
        bail!(
            "docker {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

impl Inventory for DockerInventory {
    fn labelled(&self, name: &str) -> Result<Vec<String>> {
        let out = docker(&[
            "ps",
            "-a",
            "--filter",
            &format!("label=sandcastle={name}"),
            "--filter",
            &format!("label={INSTANCE_LABEL}={}", self.instance),
            "--format",
            "{{.Names}}",
        ])?;
        Ok(out.lines().map(String::from).collect())
    }
}

/// The host at which ports the Docker daemon publishes answer from this
/// machine: `127.0.0.1` on a plain Linux daemon, another name when the daemon
/// runs in a VM (Docker Desktop, OrbStack). Found by publishing one probe
/// container labelled with the instance's key. The container gets no name of
/// ours: it is found and removed only by the ID its creation returns.
pub fn published_host(instance: &str) -> Result<String> {
    const IMAGE: &str = "busybox:1.37";
    let id = docker(&[
        "run",
        "-d",
        "--label",
        &format!("{INSTANCE_LABEL}={instance}"),
        "-p",
        "0:8080",
        IMAGE,
        "sh",
        "-c",
        "mkdir -p /www && echo ok > /www/ok && exec httpd -f -p 8080 -h /www",
    ])?
    .trim()
    .to_string();
    let found = (|| {
        let mapping = docker(&["port", &id, "8080/tcp"])?;
        let port = mapping
            .lines()
            .next()
            .and_then(|line| line.rsplit(':').next())
            .context("the probe container has no published port")?
            .trim()
            .to_string();
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(1))
            .build()?;
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            for host in ["127.0.0.1", "host.docker.internal", "docker.orb.internal"] {
                let url = format!("http://{host}:{port}/ok");
                if client
                    .get(&url)
                    .send()
                    .is_ok_and(|r| r.status().is_success())
                {
                    return Ok(host.to_string());
                }
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        bail!("no host answers on the port the probe container publishes")
    })();
    let _ = docker(&["rm", "-f", &id]);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_writes_only_on_the_expected_generation() {
        let root = std::env::temp_dir().join(format!("sandcastle-store-{}", std::process::id()));
        let store = FsStore::new(root.clone());
        assert!(store.get("journal/a").unwrap().is_none());
        assert_eq!(store.put("journal/a", b"one", 0).unwrap(), 1);
        assert!(
            store
                .put("journal/a", b"two", 0)
                .unwrap_err()
                .is::<Conflict>()
        );
        assert_eq!(store.put("journal/a", b"two", 1).unwrap(), 2);
        assert_eq!(store.get("journal/a").unwrap(), Some((b"two".to_vec(), 2)));
        assert!(store.get("../x").is_err());
        assert!(store.get("journal/a.gen").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn store_lists_the_keys_of_a_directory() {
        let root = std::env::temp_dir().join(format!("sandcastle-list-{}", std::process::id()));
        let store = FsStore::new(root.clone());
        assert!(store.list("journal").unwrap().is_empty());
        store.put("journal/b", b"b", 0).unwrap();
        store.put("journal/a", b"a", 0).unwrap();
        store.put("journal/a", b"a2", 1).unwrap();
        store.put("receipts/x", b"x", 0).unwrap();
        store.put("journal/deep/c", b"c", 0).unwrap();
        // Side files (`.gen`, `.lock`) and subdirectories are not keys.
        assert_eq!(store.list("journal").unwrap(), ["journal/a", "journal/b"]);
        assert_eq!(store.list("receipts").unwrap(), ["receipts/x"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
