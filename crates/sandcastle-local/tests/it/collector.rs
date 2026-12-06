//! The local adapter's reclamation of stored bytes: the collector's script
//! run by `sh` on a directory tree in registry:3.0.0's storage layout (no
//! container), and the docker commands of an eligibility check and of a
//! collection, as a docker double sees them (a scripted launcher), the
//! registry's answer to its probe from a local listener.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use sandcastle_core::{
    clock::ManualClock,
    process::{Cmd, Launcher, Output},
    providers::{Registry, Scan},
};
use sandcastle_local::{
    gate::{COLLECTOR, RegistryGate, STORAGE, scan},
    registry::OciRegistry,
};
use sha2::{Digest, Sha256};

fn digest(seed: &str) -> String {
    let hex = Sha256::digest(seed.as_bytes())
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
    format!("sha256:{hex}")
}

fn hex(digest: &str) -> &str {
    digest.strip_prefix("sha256:").unwrap()
}

/// registry:3.0.0's `docker/registry/v2`, as a test builds it.
struct Storage(tempfile::TempDir);

impl Storage {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn root(&self) -> &Path {
        self.0.path()
    }

    fn data(&self, digest: &str) -> PathBuf {
        let hex = hex(digest);
        self.root()
            .join(format!("blobs/sha256/{}/{hex}/data", &hex[..2]))
    }

    /// Stores `bytes` as the data of `digest`.
    fn store(&self, digest: &str, bytes: usize) {
        let data = self.data(digest);
        std::fs::create_dir_all(data.parent().unwrap()).unwrap();
        std::fs::write(data, vec![b'x'; bytes]).unwrap();
    }

    /// `repo`'s directory of `digest` under `kind` (`_layers` or
    /// `_manifests/revisions`), with its `link` when `linked`: without, it
    /// is what a DELETE leaves.
    fn dir(&self, repo: &str, kind: &str, digest: &str, linked: bool) {
        let dir = self
            .root()
            .join(format!("repositories/{repo}/{kind}/sha256/{}", hex(digest)));
        std::fs::create_dir_all(&dir).unwrap();
        if linked {
            std::fs::write(dir.join("link"), digest).unwrap();
        }
    }

    fn layer(&self, repo: &str, digest: &str) {
        self.dir(repo, "_layers", digest, true);
    }

    /// A manifest linked in `repo` with a tag naming it.
    fn manifest(&self, repo: &str, digest: &str, tag: &str) {
        self.dir(repo, "_manifests/revisions", digest, true);
        let tags = self
            .root()
            .join(format!("repositories/{repo}/_manifests/tags/{tag}"));
        std::fs::create_dir_all(tags.join("current")).unwrap();
        std::fs::write(tags.join("current/link"), digest).unwrap();
        self.dir(repo, &format!("_manifests/tags/{tag}/index"), digest, true);
    }

    /// Every file under the root with its contents.
    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        let mut todo = vec![self.root().to_path_buf()];
        while let Some(dir) = todo.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    todo.push(path);
                } else {
                    files.insert(path.clone(), std::fs::read(&path).unwrap());
                }
            }
        }
        files
    }

    /// The collector's script on this tree; `path` first in `PATH`.
    fn collect(&self, mode: &str, digests: &[&String], path: Option<&Path>) -> String {
        let mut sh = std::process::Command::new("sh");
        sh.arg("-c")
            .arg(COLLECTOR)
            .arg("collector")
            .arg(self.root());
        sh.arg(mode).args(digests);
        if let Some(path) = path {
            let inherited = std::env::var("PATH").unwrap_or_default();
            sh.env("PATH", format!("{}:{inherited}", path.display()));
        }
        let out = sh.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }
}

#[test]
fn check_names_exactly_what_delete_deletes_and_only_unlinked_owed_data_goes() {
    let s = Storage::new();
    let [
        own_layer,
        own_manifest,
        config,
        copied,
        copied_layer,
        bare,
        stray,
        gone,
    ] = [
        "own-layer",
        "own-manifest",
        "config",
        "copied",
        "copied-layer",
        "bare",
        "stray",
        "gone",
    ]
    .map(digest);
    let mine = "sandcastle/epic-a-i/aa-1";
    // aa-1 removed: its links gone, the directories a DELETE leaves stay
    s.dir(mine, "_layers", &own_layer, false);
    s.dir(mine, "_layers", &config, false);
    s.dir(mine, "_manifests/revisions", &own_manifest, false);
    // the config shared with a live incarnation; a copy by hand in a nested
    // repository; a blob linked without a manifest
    s.layer("sandcastle/epic-a-i/bb-1", &config);
    s.manifest("qa/copy-of-a", &copied, "latest");
    s.layer("qa/copy-of-a", &copied_layer);
    s.layer("qa/blob", &bare);
    for (d, bytes) in [
        (&own_layer, 1000),
        (&own_manifest, 400),
        (&config, 2),
        (&copied, 400),
        (&copied_layer, 900),
        (&bare, 7),
        (&stray, 50),
    ] {
        s.store(d, bytes);
    }
    let owed = [
        &own_layer,
        &own_manifest,
        &config,
        &copied,
        &copied_layer,
        &bare,
        &gone,
    ];
    let before = s.files();

    let checked = s.collect("check", &owed, None);
    assert_eq!(s.files(), before, "the check deleted something");
    let expected = Scan {
        unlinked: BTreeMap::from([(own_layer.clone(), 1000), (own_manifest.clone(), 400)]),
        linked: [&config, &copied, &copied_layer, &bare]
            .map(String::clone)
            .into(),
        unresolved: BTreeMap::new(),
    };
    assert_eq!(scan(&checked).unwrap(), expected);
    assert!(checked.contains(&format!("absent {gone}\n")), "{checked}");

    let deleted = s.collect("delete", &owed, None);
    assert_eq!(deleted, checked);
    let mut after = before;
    after.retain(|path, _| *path != s.data(&own_layer) && *path != s.data(&own_manifest));
    assert_eq!(s.files(), after);
    // the unlinked digest nobody owes stays
    assert!(s.data(&stray).exists());
    // done: the same call deletes nothing more
    let again = s.collect("delete", &owed, None);
    assert_eq!(scan(&again).unwrap().unlinked, BTreeMap::new());
}

#[test]
fn a_failed_link_scan_is_unresolved_for_every_digest_and_deletes_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let s = Storage::new();
    let (owned, foreign) = (digest("owned"), digest("foreign"));
    s.dir("sandcastle/epic-a-i/aa-1", "_layers", &owned, false);
    s.dir("sandcastle/epic-a-i/aa-1", "_layers", &foreign, false);
    s.layer("qa/blob", &foreign);
    s.store(&owned, 10);
    s.store(&foreign, 20);
    let malformed = "sha256:XYZ".to_owned();
    let before = s.files();
    // the directories cannot be listed, a link cannot be read (as root every
    // file reads: the tool fails instead), or the lookup of a digest among
    // the links fails (grep's status 2, not its 1 of no match)
    for (tool, code, says) in [
        ("find", 1, "the link scan failed: find:"),
        ("cat", 1, "the link scan failed: cat:"),
        ("grep", 2, "the link lookup failed: grep:"),
    ] {
        let tools = tempfile::tempdir().unwrap();
        let fails = tools.path().join(tool);
        let script =
            format!("#!/bin/sh\necho \"{tool}: '$1': Input/output error\" >&2\nexit {code}\n");
        std::fs::write(&fails, script).unwrap();
        std::fs::set_permissions(&fails, std::fs::Permissions::from_mode(0o755)).unwrap();

        for mode in ["check", "delete"] {
            let given = [&owned, &foreign, &malformed];
            let out = s.collect(mode, &given, Some(tools.path()));
            let scan = scan(&out).unwrap();
            assert!(scan.unlinked.is_empty() && scan.linked.is_empty(), "{out}");
            for d in [&owned, &foreign] {
                assert!(scan.unresolved[d].starts_with(says), "{tool} {mode}: {out}");
            }
            assert_eq!(scan.unresolved[&malformed], "not a sha256 digest");
            assert_eq!(s.files(), before, "{tool} {mode}");
        }
    }
}

/// Answers each docker command with the next scripted output, recording it.
#[derive(Default)]
struct Docker {
    seen: Mutex<Vec<Vec<String>>>,
    answers: Mutex<Vec<(i32, String)>>,
}

#[async_trait]
impl Launcher for Docker {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        self.seen.lock().unwrap().push(cmd.args.clone());
        let (code, text) = self.answers.lock().unwrap().remove(0);
        let (stdout, stderr) = if code == 0 {
            (text, String::new())
        } else {
            (String::new(), text)
        };
        Ok(Output {
            code: Some(code),
            stdout,
            stderr,
        })
    }

    async fn spawn(&self, _: &Cmd, _: &Path) -> anyhow::Result<String> {
        unreachable!()
    }
}

/// The local registry with its gate on `docker` (scripted with `answers`),
/// and a listener answering its probe.
async fn registry(answers: &[(i32, &str)]) -> (Arc<Docker>, OciRegistry) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let app = axum::Router::new().route("/v2/", axum::routing::get(|| async { "{}" }));
    tokio::spawn(async move { axum::serve(listener, app).await });
    let docker = Arc::new(Docker {
        answers: Mutex::new(answers.iter().map(|(c, t)| (*c, t.to_string())).collect()),
        ..Default::default()
    });
    let mut registry = OciRegistry::new(Some(address), "epic-a");
    registry.gate = Some(RegistryGate {
        launcher: docker.clone(),
        binary: "docker".into(),
        instance: "epic-a".into(),
        container: "sandcastle-registry-epic-a".into(),
        clock: Arc::new(ManualClock::new(Duration::from_hours(500_000))),
    });
    (docker, registry)
}

/// `free`'s record, seen by `docker` among its commands: `recorded` and
/// the digests the collection deleted.
async fn free(docker: &Arc<Docker>, registry: &OciRegistry, a: &str) -> anyhow::Result<Scan> {
    let seen = docker.clone();
    let record = move |scan: &Scan| {
        let mut line = vec!["recorded".to_owned()];
        line.extend(scan.unlinked.keys().cloned());
        seen.seen.lock().unwrap().push(line);
        Ok(())
    };
    registry.free(&[a.to_owned()], &record).await
}

fn seen(docker: &Docker) -> Vec<Vec<String>> {
    docker.seen.lock().unwrap().clone()
}

fn args(line: &str) -> Vec<String> {
    line.split(' ').map(str::to_owned).collect()
}

/// The collector's `docker run`, from the registry's image and volumes,
/// its script an argument.
fn collector_run(mode: &str, digests: &[&String]) -> Vec<String> {
    let mut run = args("run");
    if mode == "check" {
        run.extend(args("--rm --volumes-from sandcastle-registry-epic-a:ro"));
    } else {
        run.extend(args(
            "--name sandcastle-registry-epic-a-collector --volumes-from sandcastle-registry-epic-a",
        ));
    }
    run.extend(args(
        "--label sandcastle-instance=epic-a --entrypoint sh sha256:img -c",
    ));
    run.extend([
        COLLECTOR.into(),
        "collector".into(),
        STORAGE.into(),
        mode.into(),
    ]);
    run.extend(digests.iter().map(|d| (*d).clone()));
    run
}

const IMAGE: &str = "inspect -f {{.Image}} sandcastle-registry-epic-a";
const WAIT: &str = "wait sandcastle-registry-epic-a-collector";
const RM: &str = "rm -v sandcastle-registry-epic-a-collector";

#[tokio::test]
async fn the_eligibility_check_reads_the_volume_read_only_and_touches_no_gate_or_registry() {
    let (a, b) = (digest("a"), digest("b"));
    let out = format!("unlinked {a} 12\nlinked {b}\n");
    let (docker, registry) = registry(&[(0, "sha256:img\n"), (0, &out)]).await;
    let scan = registry.eligible(&[a.clone(), b.clone()]).await.unwrap();
    assert_eq!(scan.unlinked, BTreeMap::from([(a.clone(), 12)]));
    assert_eq!(
        seen(&docker),
        [args(IMAGE), collector_run("check", &[&a, &b])]
    );
}

#[tokio::test]
async fn a_collection_takes_the_gate_stops_collects_starts_probes_and_releases_in_order() {
    let a = digest("a");
    let out = format!("unlinked {a} 12\n");
    let gone = "Error: No such container: sandcastle-registry-epic-a-collector";
    let (docker, registry) = registry(&[
        (0, "sha256:img\n"),
        (0, "gate-id\n"),
        (0, ""),
        (0, "sha256:img\n"),
        (1, gone),
        (1, gone),
        (0, &out),
        (0, "0\n"),
        (0, ""),
        (0, ""),
        (0, ""),
    ])
    .await;
    let scan = free(&docker, &registry, &a).await.unwrap();
    assert_eq!(scan.unlinked, BTreeMap::from([(a.clone(), 12)]));
    let me = sandcastle_local::process::identity(std::process::id()).unwrap();
    assert_eq!(
        seen(&docker),
        [
            args(IMAGE),
            args(&format!(
                "create --name sandcastle-registry-epic-a-gate --label sandcastle-instance=epic-a \
                 --label sandcastle-gate=reclaim --label sandcastle-gate-holder={me} sha256:img"
            )),
            args("stop sandcastle-registry-epic-a"),
            args(IMAGE),
            args(WAIT),
            args(RM),
            collector_run("delete", &[&a]),
            args(WAIT),
            args(RM),
            args(&format!("recorded {a}")),
            args("start sandcastle-registry-epic-a"),
            args("rm -v gate-id"),
        ]
    );
}

#[tokio::test]
async fn a_taker_keeps_the_runs_gate_and_lets_its_running_collector_end_first() {
    let a = digest("a");
    let out = format!("absent {a}\n");
    let (docker, registry) = registry(&[
        (0, "sha256:img\n"),
        (1, "Conflict. The container name is already in use"),
        (0, "old-gate reclaim 1@1\n"),
        (0, ""),
        (0, "sha256:img\n"),
        (0, "0\n"),
        (0, ""),
        (0, &out),
        (0, "0\n"),
        (0, ""),
        (0, ""),
        (0, ""),
    ])
    .await;
    let scan = free(&docker, &registry, &a).await.unwrap();
    assert_eq!(scan, Scan::default());
    let seen = seen(&docker);
    // no gate made anew: the run's is kept and released by its id; the
    // earlier collector waited for and removed before the new one runs
    assert_eq!(seen[3], args("stop sandcastle-registry-epic-a"));
    assert_eq!(seen[5..7], [args(WAIT), args(RM)]);
    assert_eq!(seen[7], collector_run("delete", &[&a]));
    assert_eq!(seen[10], args("recorded"));
    assert_eq!(seen[11], args("start sandcastle-registry-epic-a"));
    assert_eq!(seen[12], args("rm -v old-gate"));
}

#[tokio::test]
async fn a_live_stack_ups_gate_fails_the_collection_before_anything_stops() {
    let me = sandcastle_local::process::identity(std::process::id()).unwrap();
    let (docker, registry) = registry(&[
        (0, "sha256:img\n"),
        (1, "Conflict"),
        (0, &format!("other stack-up {me}\n")),
    ])
    .await;
    let e = free(&docker, &registry, &digest("a")).await.unwrap_err();
    assert!(format!("{e:#}").contains("held by stack-up"), "{e:#}");
    assert_eq!(seen(&docker).len(), 3);
}

#[tokio::test]
async fn a_collection_whose_record_fails_leaves_the_registry_stopped_and_the_gate_held() {
    let a = digest("a");
    let out = format!("unlinked {a} 12\n");
    let gone = "Error: No such container: sandcastle-registry-epic-a-collector";
    let (docker, registry) = registry(&[
        (0, "sha256:img\n"),
        (0, "gate-id\n"),
        (0, ""),
        (0, "sha256:img\n"),
        (1, gone),
        (1, gone),
        (0, &out),
        (0, "0\n"),
        (0, ""),
    ])
    .await;
    let record = |_: &Scan| anyhow::bail!("store: unwritable");
    let e = registry.free(&[a], &record).await.unwrap_err();
    assert!(format!("{e:#}").contains("unwritable"), "{e:#}");
    // no start (a push could link a deleted digest anew), no release
    assert_eq!(seen(&docker).last().unwrap(), &args(RM));
}
