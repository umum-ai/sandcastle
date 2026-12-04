//! The local adapter (PRD §8, local column): a filesystem store, child-process
//! executions, standalone `buildx` on the local Docker daemon, the stand's
//! OCI registry for asset artifacts, the `local` state backend and teardown
//! verification by Docker labels.
//!
//! Everything lives under one data directory and carries the key of the
//! owning instance, so several instances share one machine and one daemon.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use sandcastle_core::provider::{
    BuildFailure, BuildRequest, Builder, Conflict, Executor, Inventory, Registry, StateBackend,
    Store,
};

/// The Docker label carrying the owning instance's key, beside `sandcastle=<name>`.
pub const INSTANCE_LABEL: &str = "sandcastle-instance";

/// Filesystem store. A key is a symbolic link to `<key>.<generation>`, the
/// file holding its value: a write puts the value in the next generation's
/// file, then swaps the link by an atomic rename, under an exclusive lock on
/// `<key>.lock` (which dies with its writer). Value and generation change in
/// that one rename, so a writer killed at any point leaves the key as it was
/// or as written, never a value under a stale generation. Keys hold no `.`,
/// so no key is ever a side file. A key of milestones 1–2 (a plain file, its
/// generation in `<key>.gen`) is read as such and becomes a link at its next
/// write.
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

    /// The key's lock file, locked (shared or exclusive). A delete removes
    /// lock files: a waiter that got the lock of a removed file locks the
    /// current one instead.
    fn lock(path: &Path, exclusive: bool) -> Result<File> {
        let lock = sibling(path, "lock");
        loop {
            std::fs::create_dir_all(path.parent().context("store key without parent")?)?;
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&lock)?;
            if exclusive {
                file.lock()?;
            } else {
                file.lock_shared()?;
            }
            let held = file.metadata()?.ino();
            if std::fs::metadata(&lock).is_ok_and(|m| m.ino() == held) {
                return Ok(file);
            }
        }
    }
}

fn sibling(path: &Path, extension: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(extension);
    PathBuf::from(name)
}

/// The generation of the value at `path` and the file holding it; `None`
/// when the key is absent.
fn current(path: &Path) -> Result<Option<(u64, PathBuf)>> {
    match std::fs::read_link(path) {
        Ok(target) => {
            let generation = target
                .extension()
                .and_then(|ext| ext.to_str()?.parse().ok())
                .with_context(|| {
                    format!("store link {} -> {}", path.display(), target.display())
                })?;
            Ok(Some((generation, path.with_file_name(target))))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        // A plain file: a key of milestones 1–2.
        Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {
            let generation = match std::fs::read_to_string(sibling(path, "gen")) {
                Ok(text) => text.trim().parse()?,
                // Its writer died between the value and its first generation.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => 1,
                Err(e) => return Err(e.into()),
            };
            Ok(Some((generation, path.to_path_buf())))
        }
        Err(e) => Err(e.into()),
    }
}

impl Store for FsStore {
    fn get(&self, key: &str) -> Result<Option<(Vec<u8>, u64)>> {
        let path = self.path(key)?;
        loop {
            let Some((generation, file)) = current(&path)? else {
                return Ok(None);
            };
            if file == path {
                // A plain file: its writer changed value and `.gen` apart.
                let _lock = Self::lock(&path, false)?;
                if let Some((generation, _)) = current(&path)?.filter(|(_, f)| *f == path) {
                    return Ok(Some((std::fs::read(&path)?, generation)));
                }
                continue;
            }
            match std::fs::read(&file) {
                Ok(bytes) => return Ok(Some((bytes, generation))),
                // A write in between removed the file read: read again.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64> {
        let path = self.path(key)?;
        let _lock = Self::lock(&path, true)?;
        let before = current(&path)?;
        if before.as_ref().map_or(0, |(generation, _)| *generation) != if_generation {
            return Err(Conflict.into());
        }
        let next = if_generation + 1;
        let file = sibling(&path, &next.to_string());
        let mut out = File::create(&file)?;
        std::io::Write::write_all(&mut out, value)?;
        out.sync_all()?;
        let link = sibling(&path, "link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(file.file_name().context("store file name")?, &link)?;
        std::fs::rename(&link, &path)?;
        if let Some((_, old)) = before.filter(|(_, old)| *old != path) {
            let _ = std::fs::remove_file(old);
        }
        let _ = std::fs::remove_file(sibling(&path, "gen"));
        Ok(next)
    }

    fn list(&self, dir: &str) -> Result<Vec<String>> {
        let entries = match std::fs::read_dir(self.path(dir)?) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        // A key is listed while any file of it is left (its link, or only
        // the side files a delete cut short left): a later delete of it
        // finishes the removal; its value is gone (`get` answers none).
        let mut keys = std::collections::BTreeSet::new();
        for entry in entries {
            let entry = entry?;
            let part = entry.file_name().to_string_lossy().into_owned();
            let kind = entry.file_type()?;
            let key = part.split('.').next().unwrap_or_default();
            if !key.is_empty() && (kind.is_symlink() || kind.is_file()) {
                keys.insert(format!("{dir}/{key}"));
            }
        }
        Ok(keys.into_iter().collect())
    }

    fn delete(&self, dir: &str) -> Result<()> {
        // Nothing writes under `dir` meanwhile (a staging's bundles change
        // only under its lease, the logs of an ended life no more at all),
        // so no key lock is taken. One rename takes every key out of
        // lookup; the removal after it, cut short, is finished by the next
        // delete of `dir` (`<dir>.deleting` is no key).
        let path = self.path(dir)?;
        let gone = sibling(&path, "deleting");
        let absent = |result: std::io::Result<()>| match result {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
        // `dir` may be a key itself: its link goes first (out of lookup),
        // then its side files below.
        if path.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
            absent(std::fs::remove_file(&path))?;
        }
        absent(std::fs::remove_dir_all(&gone))?;
        absent(std::fs::rename(&path, &gone))?;
        absent(std::fs::remove_dir_all(&gone))?;
        // The side files of a key `dir` (`<key>.<generation>`, `.lock`,
        // `.gen`), also those a delete cut short left behind.
        let (Some(parent), Some(part)) = (path.parent(), path.file_name()) else {
            return Ok(());
        };
        let prefix = format!("{}.", part.to_string_lossy());
        let entries = match std::fs::read_dir(parent) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(&prefix)
                && !entry.file_type()?.is_dir()
            {
                absent(std::fs::remove_file(entry.path()))?;
            }
        }
        Ok(())
    }
}

/// The environment variable naming the execution a process belongs to; every
/// process of an execution inherits it from the converge.
pub const EXECUTION_ENV: &str = "SANDCASTLE_EXECUTION";
/// The environment variable naming the data directory of the instance an
/// execution belongs to (`stack-down` finds the executions by it).
pub const DATA_DIR_ENV: &str = "SANDCASTLE_EXECUTION_OF";

/// The pids of the processes for which `test(cmdline, environ)` holds; the
/// fields are `\0`-separated as in `/proc`. Processes gone, not ours
/// (unreadable) or zombies (empty) are skipped.
// shortcut: reads /proc, so Linux only; read `ps -E` output when the local adapter supports macOS.
pub fn processes(test: impl Fn(&[u8], &[u8]) -> bool) -> Result<Vec<u32>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc").context("list /proc")? {
        let entry = entry?;
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
            continue;
        };
        let (Ok(cmdline), Ok(environ)) = (
            std::fs::read(entry.path().join("cmdline")),
            std::fs::read(entry.path().join("environ")),
        ) else {
            continue;
        };
        if !cmdline.is_empty() && test(&cmdline, &environ) {
            found.push(pid);
        }
    }
    Ok(found)
}

fn fields(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split(|b| *b == 0).collect()
}

/// Starts `sandcastle converge` as a child process in its own process group
/// (so it outlives `serve`, and its pid is its group's id), with
/// `SANDCASTLE_EXECUTION=<execution>` and `SANDCASTLE_EXECUTION_OF=<data>` in
/// its environment, which its descendants (`tofu`, `buildx`) inherit; its
/// output goes to `<logs>/converge-<name>-<seq>-<execution>.log`. An
/// execution is alive while any process carrying its marker lives: nothing is
/// recorded by the launcher, so a launcher that died, a restarted `serve` or a
/// reused pid change nothing.
pub struct ChildExecutor {
    pub exe: PathBuf,
    /// Arguments every execution gets after `converge`: `--data-dir <data>`
    /// first, then the instance and the GitHub URL.
    pub base_args: Vec<String>,
    pub data_dir: PathBuf,
    pub logs: PathBuf,
}

impl Executor for ChildExecutor {
    fn start(&self, execution: &str, args: &[String]) -> Result<()> {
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
            .env(EXECUTION_ENV, execution)
            .env(DATA_DIR_ENV, &self.data_dir)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .process_group(0)
            .spawn()
            .with_context(|| format!("start {}", self.exe.display()))?;
        // Reap it while we live; if we die first, init does.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    fn alive(&self, execution: &str) -> Result<bool> {
        let marker = format!("{EXECUTION_ENV}={execution}");
        Ok(!processes(|_, environ| fields(environ).contains(&marker.as_bytes()))?.is_empty())
    }

    fn converging(&self, name: &str) -> Result<bool> {
        let data_dir = self.data_dir.to_string_lossy();
        let pairs = [
            ["--data-dir".as_bytes(), data_dir.as_bytes()],
            ["--name".as_bytes(), name.as_bytes()],
        ];
        Ok(!processes(|cmdline, _| {
            let args = fields(cmdline);
            args.contains(&b"converge".as_slice())
                && pairs.iter().all(|pair| args.windows(2).any(|w| w == pair))
        })?
        .is_empty())
    }
}

/// Standalone `buildx` (`SANDCASTLE_BUILDX`, default `buildx` on PATH),
/// loading into the local Docker daemon; the image is used by its id and
/// tagged `sandcastle-build:<instance>.<attempt>` (removed by `stack-down`).
/// An export (`assets`) writes the target stage's files into its directory
/// (`--output type=local`) and loads nothing.
pub struct BuildxBuilder {
    binary: String,
    instance: String,
}

impl BuildxBuilder {
    pub fn from_env(instance: &str) -> BuildxBuilder {
        BuildxBuilder {
            binary: std::env::var("SANDCASTLE_BUILDX").unwrap_or_else(|_| "buildx".into()),
            instance: instance.into(),
        }
    }
}

/// The image repository attempt tags are in.
pub const BUILD_REPOSITORY: &str = "sandcastle-build";
const BUILD_EXCERPT_LINES: usize = 20;

impl Builder for BuildxBuilder {
    fn version(&self) -> Result<String> {
        let output = Command::new(&self.binary)
            .arg("version")
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("run {} version", self.binary))?;
        if !output.status.success() {
            bail!("{} version failed ({})", self.binary, output.status);
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    fn build(&self, request: &BuildRequest) -> Result<String, BuildFailure> {
        let iid = sibling(&request.context, "iid");
        let _ = std::fs::remove_file(&iid);
        let cannot = |e: std::io::Error| BuildFailure {
            message: format!("cannot run {}: {e}", self.binary),
            excerpt: String::new(),
            output: String::new(),
        };
        if let Some(dir) = request.log.parent() {
            std::fs::create_dir_all(dir).map_err(cannot)?;
        }
        let log = File::create(&request.log).map_err(cannot)?;
        let mut command = Command::new(&self.binary);
        command.args(["build", "--progress=plain"]);
        match &request.export {
            Some(dir) => command
                .arg("--output")
                .arg(format!("type=local,dest={}", dir.display())),
            None => command
                .args(["--load", "--iidfile"])
                .arg(&iid)
                .arg("--tag")
                .arg(format!(
                    "{BUILD_REPOSITORY}:{}.{}",
                    self.instance, request.attempt
                )),
        };
        command
            .arg("--file")
            .arg(request.context.join(&request.dockerfile));
        if let Some(target) = &request.target {
            command.args(["--target", target]);
        }
        let mut child = command
            .arg(&request.context)
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(cannot)?)
            .stderr(log)
            .spawn()
            .map_err(cannot)?;
        sandcastle_core::fault::point("build", Some(child.id()));
        let status = child.wait().map_err(cannot)?;
        let output = std::fs::read(&request.log).unwrap_or_default();
        let output = String::from_utf8_lossy(&output).into_owned();
        let excerpt = sandcastle_iac::tail(&output, BUILD_EXCERPT_LINES);
        if !status.success() {
            return Err(BuildFailure {
                // The whole output is linked from the failure, not named by path.
                message: format!("buildx build failed ({status})"),
                excerpt,
                output,
            });
        }
        if let Some(dir) = &request.export {
            return Ok(dir.to_string_lossy().into_owned());
        }
        std::fs::read_to_string(&iid)
            .map(|id| id.trim().to_string())
            .map_err(|e| BuildFailure {
                message: format!("buildx wrote no image id: {e}"),
                excerpt,
                output,
            })
    }
}

/// The repository of the stand's registry every asset artifact goes to:
/// one for all services, since identical contents (one build key) may serve
/// several of them.
pub const ASSETS_REPOSITORY: &str = "sandcastle/assets";
const MANIFEST_TYPE: &str = "application/vnd.oci.image.manifest.v1+json";
const ARTIFACT_TYPE: &str = "application/vnd.sandcastle.assets.v1";
const LAYER_TYPE: &str = "application/vnd.oci.image.layer.v1.tar+gzip";
const EMPTY_TYPE: &str = "application/vnd.oci.empty.v1+json";
const REGISTRY_TIMEOUT: Duration = Duration::from_secs(300);

/// The stand's OCI registry (`registry:2`, started by `stack-up`) at the
/// address in `<data>/registry.addr`, read at each use. An artifact is one
/// layer, a deterministic gzipped tar of the files (sorted, fixed times and
/// owners), and an empty config, pushed untagged by its manifest's digest:
/// the same files give the same artifact, so a push repeated after a kill
/// adds none. Push and pull go through `oci-client`; `exists` and `delete`
/// are one request each.
pub struct LocalRegistry {
    pub data_dir: PathBuf,
}

/// `sha256:<64 hex>`, or an error: a digest goes into URLs.
fn check_digest(digest: &str) -> Result<()> {
    let hex = digest.strip_prefix("sha256:").unwrap_or_default();
    anyhow::ensure!(
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "{digest:?} is not a digest sha256:<64 hex>"
    );
    Ok(())
}

fn digest_of(bytes: &[u8]) -> String {
    format!("sha256:{}", sandcastle_core::build::sha256(bytes))
}

/// Runs `future` on a runtime of its own in a thread of its own: callers
/// may run in another runtime's blocking pool.
fn block_on<T: Send>(future: impl std::future::Future<Output = Result<T>> + Send) -> Result<T> {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(async {
                        tokio::time::timeout(REGISTRY_TIMEOUT, future)
                            .await
                            .context("the registry did not answer in time")?
                    })
            })
            .join()
            .map_err(|_| anyhow::anyhow!("the registry client panicked"))?
    })
}

/// An `oci-client` for a plain-HTTP registry, anonymous.
async fn oci(reference: &oci_client::Reference) -> oci_client::Client {
    let client = oci_client::Client::new(oci_client::client::ClientConfig {
        protocol: oci_client::client::ClientProtocol::Http,
        ..Default::default()
    });
    client
        .store_auth_if_needed(
            reference.resolve_registry(),
            &oci_client::secrets::RegistryAuth::Anonymous,
        )
        .await;
    client
}

type Tar = tar::Builder<flate2::write::GzEncoder<Vec<u8>>>;

/// Adds what is under `dir` as `<prefix><name>`, sorted: directories (empty
/// ones too) as directories, symlinks as symlinks (never followed, so nothing
/// outside `dir` is read).
fn add_files(tar: &mut Tar, dir: &Path, prefix: &str) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .with_context(|| format!("read {}", dir.display()))?
        .collect::<std::io::Result<_>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.file_type()?.is_dir() {
            tar.append_dir(&name, entry.path())?;
            add_files(tar, &entry.path(), &format!("{name}/"))?;
        } else {
            tar.append_path_with_name(entry.path(), &name)?;
        }
    }
    Ok(())
}

/// The files under `dir` as a deterministic gzipped tar.
fn pack_files(dir: &Path) -> Result<Vec<u8>> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    tar.mode(tar::HeaderMode::Deterministic);
    tar.follow_symlinks(false);
    add_files(&mut tar, dir, "")?;
    Ok(tar.into_inner()?.finish()?)
}

/// Unpacks a gzipped tar into `dest`; the kill point `pull` follows its
/// first file.
fn unpack_files(layer: &[u8], dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(layer));
    for (n, entry) in archive.entries()?.enumerate() {
        // `unpack_in` refuses entries escaping `dest`.
        entry?.unpack_in(dest)?;
        if n == 0 {
            sandcastle_core::fault::point("pull", None);
        }
    }
    Ok(())
}

impl LocalRegistry {
    fn reference(&self, digest: &str) -> Result<oci_client::Reference> {
        check_digest(digest)?;
        Ok(oci_client::Reference::with_digest(
            registry_addr(&self.data_dir)?,
            ASSETS_REPOSITORY.into(),
            digest.into(),
        ))
    }

    /// The status `method` on the manifest `digest` answers.
    fn manifest_request(&self, method: reqwest::Method, digest: &str) -> Result<u16> {
        check_digest(digest)?;
        let url = format!(
            "http://{}/v2/{ASSETS_REPOSITORY}/manifests/{digest}",
            registry_addr(&self.data_dir)?
        );
        let response = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()?
            .request(method.clone(), &url)
            .header("accept", MANIFEST_TYPE)
            .send()
            .with_context(|| format!("{method} {url}"))?;
        Ok(response.status().as_u16())
    }
}

impl Registry for LocalRegistry {
    fn exists(&self, digest: &str) -> Result<bool> {
        match self.manifest_request(reqwest::Method::HEAD, digest)? {
            200 => Ok(true),
            404 => Ok(false),
            status => bail!("the registry answered {status} for {digest}"),
        }
    }

    fn push(&self, dir: &Path) -> Result<String> {
        let layer = pack_files(dir)?;
        let config = b"{}".to_vec();
        let (layer_digest, config_digest) = (digest_of(&layer), digest_of(&config));
        // `preserve_order`: the manifest's bytes, so its digest, are fixed.
        let manifest = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 2,
            "mediaType": MANIFEST_TYPE,
            "artifactType": ARTIFACT_TYPE,
            "config": { "mediaType": EMPTY_TYPE, "digest": config_digest, "size": config.len() },
            "layers": [{ "mediaType": LAYER_TYPE, "digest": layer_digest, "size": layer.len() }],
        }))?;
        let digest = digest_of(&manifest);
        let reference = self.reference(&digest)?;
        block_on(async {
            let client = oci(&reference).await;
            client.push_blob(&reference, layer, &layer_digest).await?;
            client.push_blob(&reference, config, &config_digest).await?;
            client
                .push_manifest_raw(&reference, manifest, MANIFEST_TYPE.parse()?)
                .await?;
            Ok(())
        })
        .with_context(|| format!("push {reference}"))?;
        Ok(digest)
    }

    fn pull(&self, digest: &str, dest: &Path) -> Result<()> {
        let reference = self.reference(digest)?;
        let layer = block_on(async {
            let client = oci(&reference).await;
            let (body, _) = client
                .pull_manifest_raw(
                    &reference,
                    &oci_client::secrets::RegistryAuth::Anonymous,
                    &[MANIFEST_TYPE],
                )
                .await?;
            anyhow::ensure!(
                digest_of(&body) == digest,
                "the manifest's content is not {digest}"
            );
            let manifest: oci_client::manifest::OciImageManifest = serde_json::from_slice(&body)?;
            let [layer] = manifest.layers.as_slice() else {
                bail!("{} layers, not one", manifest.layers.len());
            };
            anyhow::ensure!(
                layer.media_type == LAYER_TYPE,
                "a layer of type {}",
                layer.media_type
            );
            let mut bytes = Vec::new();
            // Checks the blob against the layer's digest.
            client.pull_blob(&reference, layer, &mut bytes).await?;
            Ok(bytes)
        })
        .with_context(|| format!("pull {reference}"))?;
        unpack_files(&layer, dest)
    }

    fn delete(&self, digest: &str) -> Result<()> {
        match self.manifest_request(reqwest::Method::DELETE, digest)? {
            202 | 404 => Ok(()),
            status => bail!("the registry answered {status} to the delete of {digest}"),
        }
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

    fn empty(&self, prefix: &str) -> Result<bool> {
        let path = self.root.join(prefix).join("terraform.tfstate");
        let text = match std::fs::read(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(e) => return Err(e.into()),
        };
        let state: serde_json::Value =
            serde_json::from_slice(&text).with_context(|| format!("read {}", path.display()))?;
        Ok(state["resources"]
            .as_array()
            .is_none_or(|resources| resources.is_empty()))
    }

    fn remove(&self, prefix: &str) -> Result<()> {
        match std::fs::remove_dir_all(self.root.join(prefix)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

/// Containers and volumes of this instance labelled with a staging's name.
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
        let staging = format!("label=sandcastle={name}");
        let instance = format!("label={INSTANCE_LABEL}={}", self.instance);
        let filters = ["--filter", &staging, "--filter", &instance];
        let containers =
            docker(&[&["ps", "-a"], &filters[..], &["--format", "{{.Names}}"]].concat())?;
        let volumes =
            docker(&[&["volume", "ls"], &filters[..], &["--format", "{{.Name}}"]].concat())?;
        Ok(containers
            .lines()
            .map(String::from)
            .chain(volumes.lines().map(|volume| format!("volume {volume}")))
            .collect())
    }
}

/// Migration jobs (PRD §7.3 step 6) on the local Docker daemon: a job is a
/// container the stack created (and did not start), named as the stack's
/// `sandcastle.migrate` lists it and carrying both labels of the staging
/// (`sandcastle=<name>` and this instance's key); no other container is
/// ever acted on. It runs in the daemon, outside any converge's process
/// group: `docker start` returns at once, `docker wait` waits for its end.
pub struct DockerJobs {
    pub instance: String,
}

impl DockerJobs {
    /// The id of the job's container, which must carry both labels.
    fn container(&self, name: &str, job: &str) -> Result<Option<String>> {
        let out = docker(&[
            "ps",
            "-a",
            "--filter",
            &format!("label=sandcastle={name}"),
            "--filter",
            &format!("label={INSTANCE_LABEL}={}", self.instance),
            "--format",
            "{{.ID}} {{.Names}}",
        ])?;
        Ok(out.lines().find_map(|line| {
            let (id, names) = line.split_once(' ')?;
            names.split(',').any(|n| n == job).then(|| id.to_string())
        }))
    }

    fn require(&self, name: &str, job: &str) -> Result<String> {
        self.container(name, job)?.with_context(|| {
            format!(
                "no container {job} labelled sandcastle={name} and {INSTANCE_LABEL}={}",
                self.instance
            )
        })
    }
}

impl sandcastle_core::provider::Jobs for DockerJobs {
    fn start(&self, name: &str, job: &str) -> Result<()> {
        docker(&["start", &self.require(name, job)?])?;
        Ok(())
    }

    fn running(&self, name: &str, job: &str) -> Result<bool> {
        let Some(id) = self.container(name, job)? else {
            return Ok(false);
        };
        Ok(docker(&["inspect", "--format", "{{.State.Running}}", &id])?.trim() == "true")
    }

    fn wait(&self, name: &str, job: &str) -> Result<i64> {
        let out = docker(&["wait", &self.require(name, job)?])?;
        out.trim()
            .parse()
            .with_context(|| format!("docker wait {job} answered {out:?}"))
    }

    fn log(&self, name: &str, job: &str) -> Result<String> {
        let id = self.require(name, job)?;
        // Only the current run's output: earlier runs of the same container
        // logged before it started.
        let started = docker(&["inspect", "--format", "{{.State.StartedAt}}", &id])?;
        let output = Command::new("docker")
            .args(["logs", "--since", started.trim(), &id])
            .output()
            .context("run docker logs")?;
        if !output.status.success() {
            bail!(
                "docker logs {job} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        // The fixture's jobs write everything to stdout; a job's stderr
        // follows its stdout here (their interleaving is lost).
        Ok(format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ))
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

/// The stand's OCI registry now, as `host:port`: `<data_dir>/registry.addr`,
/// which `stack-up` rewrites (atomically) at every start, the port possibly
/// changed. Read at each call, never kept; an error names the file when it is
/// missing or holds no `host:port`.
pub fn registry_addr(data_dir: &Path) -> Result<String> {
    let path = data_dir.join("registry.addr");
    let text = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "the stand's registry address {} cannot be read (scripts/stack-up.sh writes it)",
            path.display()
        )
    })?;
    let addr = text.trim();
    let valid = addr.rsplit_once(':').is_some_and(|(host, port)| {
        !host.is_empty()
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            && port.parse::<u16>().is_ok_and(|port| port != 0)
    });
    anyhow::ensure!(
        valid,
        "the stand's registry address {} holds {addr:?}, not host:port",
        path.display()
    );
    Ok(addr.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_files_pack_to_the_same_layer_and_unpack_whole() {
        let root = std::env::temp_dir().join(format!("sandcastle-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let files = root.join("files");
        std::fs::create_dir_all(files.join("css")).unwrap();
        std::fs::write(files.join("index.html"), "page").unwrap();
        std::fs::write(files.join("css/page.css"), "body {}").unwrap();
        std::fs::create_dir_all(files.join("empty")).unwrap();
        std::os::unix::fs::symlink("css/page.css", files.join("style.css")).unwrap();
        // A link out of the export is kept as a link, never read.
        std::os::unix::fs::symlink("/etc", files.join("out")).unwrap();
        let layer = pack_files(&files).unwrap();
        // Other times, same contents: the same bytes, so the same artifact.
        std::thread::sleep(Duration::from_millis(1100));
        std::fs::write(files.join("index.html"), "page").unwrap();
        assert_eq!(pack_files(&files).unwrap(), layer);
        let out = root.join("out");
        unpack_files(&layer, &out).unwrap();
        assert_eq!(std::fs::read(out.join("index.html")).unwrap(), b"page");
        assert_eq!(std::fs::read(out.join("css/page.css")).unwrap(), b"body {}");
        assert!(out.join("empty").symlink_metadata().unwrap().is_dir());
        assert_eq!(
            std::fs::read_link(out.join("style.css")).unwrap(),
            Path::new("css/page.css")
        );
        assert_eq!(std::fs::read(out.join("style.css")).unwrap(), b"body {}");
        assert_eq!(
            std::fs::read_link(out.join("out")).unwrap(),
            Path::new("/etc")
        );
        for bad in ["", "sha256:abc", &format!("sha256:{}", "A".repeat(64))] {
            assert!(check_digest(bad).is_err(), "{bad}");
        }
        check_digest(&digest_of(b"x")).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn registry_addr_is_read_at_each_call() {
        let dir = std::env::temp_dir().join(format!("sandcastle-registry-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("registry.addr");
        let _ = std::fs::remove_file(&file);
        assert!(format!("{:#}", registry_addr(&dir).unwrap_err()).contains("registry.addr"));
        let replace = |value: &str| {
            std::fs::write(dir.join("registry.addr.tmp"), value).unwrap();
            std::fs::rename(dir.join("registry.addr.tmp"), &file).unwrap();
        };
        replace("host.docker.internal:36321\n");
        assert_eq!(registry_addr(&dir).unwrap(), "host.docker.internal:36321");
        replace("127.0.0.1:5001\n");
        assert_eq!(registry_addr(&dir).unwrap(), "127.0.0.1:5001");
        for bad in [
            "",
            "\n",
            "localhost",
            ":5000",
            "http://h:1",
            "h:0",
            "h:70000",
            "h/x:1",
        ] {
            replace(bad);
            assert!(registry_addr(&dir).is_err(), "{bad:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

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
    fn a_deleted_namespace_is_gone_with_what_a_cut_delete_left() {
        let root = std::env::temp_dir().join(format!("sandcastle-delete-{}", std::process::id()));
        let store = FsStore::new(root.clone());
        store.delete("bundles/demo").unwrap();
        store.put("bundles/demo/a", b"one", 0).unwrap();
        store.put("bundles/demo/a", b"two", 1).unwrap();
        store.put("bundles/demo/b", b"b", 0).unwrap();
        store.put("bundles/other/a", b"o", 0).unwrap();
        // A delete cut short: the key unlinked, its value file left; it is
        // listed, with no value, until a delete finishes it.
        std::fs::remove_file(root.join("bundles/demo/b")).unwrap();
        assert_eq!(
            store.list("bundles/demo").unwrap(),
            ["bundles/demo/a", "bundles/demo/b"]
        );
        assert_eq!(store.get("bundles/demo/b").unwrap(), None);
        store.delete("bundles/demo").unwrap();
        assert!(!root.join("bundles/demo").exists());
        // A delete cut short after its rename: lookup sees nothing, the next
        // delete removes what is left.
        store.put("bundles/demo/c", b"c", 0).unwrap();
        let gone = root.join("bundles/demo.deleting");
        std::fs::rename(root.join("bundles/demo"), &gone).unwrap();
        std::fs::remove_file(gone.join("c.1")).unwrap();
        assert_eq!(store.list("bundles").unwrap(), Vec::<String>::new());
        assert_eq!(store.get("bundles/demo/c").unwrap(), None);
        store.put("bundles/demo/c", b"again", 0).unwrap();
        store.delete("bundles/demo").unwrap();
        assert!(!gone.exists() && !root.join("bundles/demo").exists());
        assert_eq!(store.get("bundles/demo/a").unwrap(), None);
        assert_eq!(store.list("bundles/other").unwrap(), ["bundles/other/a"]);
        assert_eq!(store.put("bundles/demo/a", b"new", 0).unwrap(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_deleted_key_is_gone_with_its_side_files_and_nothing_else() {
        let root = std::env::temp_dir().join(format!("sandcastle-delkey-{}", std::process::id()));
        let store = FsStore::new(root.clone());
        store.put("events/demo/1", b"one", 0).unwrap();
        store.put("events/demo/1", b"two", 1).unwrap();
        store.put("events/demo/11", b"eleven", 0).unwrap();
        store.delete("events/demo/1").unwrap();
        assert_eq!(store.get("events/demo/1").unwrap(), None);
        assert_eq!(store.list("events/demo").unwrap(), ["events/demo/11"]);
        let left: Vec<String> = std::fs::read_dir(root.join("events/demo"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("1."))
            .collect();
        assert!(left.is_empty(), "{left:?}");
        // A delete cut short after the link went: the next one removes the rest.
        store.put("events/demo/2", b"x", 0).unwrap();
        std::fs::remove_file(root.join("events/demo/2")).unwrap();
        store.delete("events/demo/2").unwrap();
        assert!(!root.join("events/demo/2.1").exists());
        assert_eq!(store.put("events/demo/2", b"again", 0).unwrap(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_purge_cut_after_an_unlink_is_finished_by_the_next_one() {
        use sandcastle_core::events;
        let root = std::env::temp_dir().join(format!("sandcastle-purge-{}", std::process::id()));
        let store = FsStore::new(root.clone());
        for seq in 1..=2 {
            events::append(&store, "demo", seq, "start", serde_json::json!({})).unwrap();
            events::put_log(&store, "demo", seq, "build-hello", "output").unwrap();
        }
        // The purge of seq 1 died right after unlinking its keys.
        std::fs::remove_file(root.join("events/demo/1")).unwrap();
        std::fs::remove_file(root.join("logs/demo/1-build-hello")).unwrap();
        events::purge(&store, "demo", 1).unwrap();
        for dir in ["events/demo", "logs/demo"] {
            let left: Vec<String> = std::fs::read_dir(root.join(dir))
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with("1"))
                .collect();
            assert!(left.is_empty(), "{dir}: {left:?}");
        }
        assert_eq!(events::read(&store, "demo", 2).unwrap().events.len(), 1);
        assert_eq!(
            events::get_log(&store, "demo", 2, "build-hello")
                .unwrap()
                .as_deref(),
            Some("output")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn local_state_is_empty_without_resources_and_removed() {
        let root = std::env::temp_dir().join(format!("sandcastle-state-{}", std::process::id()));
        let state = LocalState { root: root.clone() };
        assert!(state.empty("demo").unwrap());
        let (_, settings) = state.backend("demo").unwrap();
        let file = PathBuf::from(&settings["path"]);
        std::fs::write(&file, r#"{"resources": [{"type": "docker_container"}]}"#).unwrap();
        assert!(!state.empty("demo").unwrap());
        std::fs::write(&file, r#"{"version": 4, "resources": []}"#).unwrap();
        assert!(state.empty("demo").unwrap());
        state.remove("demo").unwrap();
        state.remove("demo").unwrap();
        assert!(!root.join("demo").exists());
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

    #[test]
    fn a_writer_killed_mid_write_leaves_the_conditional_write_holding() {
        let root = std::env::temp_dir().join(format!("sandcastle-crash-{}", std::process::id()));
        let store = FsStore::new(root.clone());
        assert_eq!(store.put("journal/a", b"one", 0).unwrap(), 1);
        // A writer died after writing generation 2's value, before the swap.
        std::fs::write(root.join("journal/a.2"), b"half").unwrap();
        std::fs::write(root.join("journal/a.link"), b"").unwrap();
        assert_eq!(store.get("journal/a").unwrap(), Some((b"one".to_vec(), 1)));
        assert_eq!(store.list("journal").unwrap(), ["journal/a"]);
        // The next writer completes generation 2; a stale write on 1 fails.
        assert_eq!(store.put("journal/a", b"two", 1).unwrap(), 2);
        assert!(
            store
                .put("journal/a", b"stale", 1)
                .unwrap_err()
                .is::<Conflict>()
        );
        assert_eq!(store.get("journal/a").unwrap(), Some((b"two".to_vec(), 2)));
        assert!(!root.join("journal/a.1").exists());
        // A create that died before its swap left no key: it can be created once.
        std::fs::write(root.join("journal/b.1"), b"half").unwrap();
        assert_eq!(store.get("journal/b").unwrap(), None);
        assert_eq!(store.put("journal/b", b"b", 0).unwrap(), 1);
        assert!(
            store
                .put("journal/b", b"again", 0)
                .unwrap_err()
                .is::<Conflict>()
        );
        // The path of a key reads as its plain JSON value.
        assert_eq!(std::fs::read(root.join("journal/b")).unwrap(), b"b");
        // A key of milestones 1-2 (plain file + `.gen`) keeps its generation.
        std::fs::write(root.join("journal/old"), b"old").unwrap();
        std::fs::write(root.join("journal/old.gen"), b"4").unwrap();
        assert_eq!(
            store.get("journal/old").unwrap(),
            Some((b"old".to_vec(), 4))
        );
        assert!(
            store
                .put("journal/old", b"x", 3)
                .unwrap_err()
                .is::<Conflict>()
        );
        assert_eq!(store.put("journal/old", b"new", 4).unwrap(), 5);
        assert_eq!(
            store.get("journal/old").unwrap(),
            Some((b"new".to_vec(), 5))
        );
        assert!(!root.join("journal/old.gen").exists());
        assert_eq!(
            store.list("journal").unwrap(),
            ["journal/a", "journal/b", "journal/old"]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    fn executor(data_dir: &str) -> ChildExecutor {
        ChildExecutor {
            exe: "/bin/true".into(),
            base_args: vec![],
            data_dir: data_dir.into(),
            logs: std::env::temp_dir(),
        }
    }

    /// Kills the process group `pid` leads, reaps it and waits (bounded)
    /// until `gone` holds.
    fn kill_group(mut child: std::process::Child, gone: impl Fn() -> bool) {
        let group = format!("-{}", child.id());
        assert!(
            Command::new("kill")
                .args(["-KILL", "--", &group])
                .status()
                .unwrap()
                .success()
        );
        child.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !gone() {
            assert!(Instant::now() < deadline, "still alive");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn an_execution_is_alive_while_a_process_carries_its_marker() {
        let execution = format!("t{}-alive", std::process::id());
        // Started by nobody this adapter knows; no pid record anywhere.
        let child = Command::new("sh")
            .args(["-c", "sleep 60 & wait"])
            .env(EXECUTION_ENV, &execution)
            .process_group(0)
            .spawn()
            .unwrap();
        let executor = executor("/nowhere");
        assert!(executor.alive(&execution).unwrap());
        assert!(!executor.alive(&format!("{execution}-other")).unwrap());
        kill_group(child, || !executor.alive(&execution).unwrap());
    }

    #[test]
    fn a_converge_dying_before_it_takes_the_lease_uses_up_its_starts() {
        use sandcastle_core::model::{Desired, Journal, Observed, Op, ResultBlock};
        use sandcastle_core::reconcile::{Action, start};
        let root = std::env::temp_dir().join(format!("sandcastle-early-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = FsStore::new(root.join("store"));
        let journal = Journal {
            desired: Desired {
                seq: 1,
                op: Op::Up,
                composition: Default::default(),
                stack: None,
                receipt: None,
                digests: None,
            },
            observed: Observed {
                result: ResultBlock::converging("demo", 1, Default::default()),
                step: None,
                starts: 0,
            },
            lease: None,
            superseded: Default::default(),
            receipts: Default::default(),
            applies: None,
            bundles: None,
            watermark: None,
            expires_at: None,
            release: None,
            jobs: Vec::new(),
            destroyed_seq: None,
            settles: None,
            refused: Default::default(),
        };
        sandcastle_core::ops::update(&store, "demo", |_| Ok(Some(journal.clone()))).unwrap();
        // A real child that exits at once, as one whose config does not load.
        let executor = ChildExecutor {
            exe: "/bin/false".into(),
            logs: root.join("logs"),
            ..executor(&root.to_string_lossy())
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut actions = vec![];
        while actions.len() < 4 {
            assert!(Instant::now() < deadline, "{actions:?}");
            match start(&store, &executor, "demo").unwrap() {
                Some(action) => actions.push(action),
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        let started = |start| Action::Started { seq: 1, start };
        assert_eq!(
            actions,
            [
                started(1),
                started(2),
                started(3),
                Action::Failed { seq: 1 }
            ]
        );
        let journal = sandcastle_core::ops::load(&store, "demo").unwrap().unwrap();
        assert_eq!(journal.observed.starts, 3);
        let error = journal.observed.result.error.unwrap();
        assert!(error.message.contains("crashed repeatedly"), "{error:?}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_live_legacy_converge_without_a_pid_file_holds_a_milestone_2_lease() {
        let data = format!("/tmp/sandcastle-legacy-{}", std::process::id());
        // The arguments milestone 2 gave a converge, and no marker in its environment.
        let child = Command::new("sh")
            .args(["-c", "sleep 60; true", "converge", "--data-dir", &data])
            .args(["--instance", "k", "--github-url", "http://x"])
            .args(["--name", "demo", "--seq", "3"])
            .process_group(0)
            .spawn()
            .unwrap();
        let ours = executor(&data);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ours.converging("demo").unwrap() {
            assert!(Instant::now() < deadline, "the legacy converge is not seen");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!ours.converging("other").unwrap());
        assert!(!executor("/tmp/elsewhere").converging("demo").unwrap());
        kill_group(child, || !ours.converging("demo").unwrap());
    }
}
