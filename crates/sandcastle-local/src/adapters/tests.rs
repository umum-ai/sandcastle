//! The unit tests of the local adapters.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    sync::Mutex,
};

use sandcastle_core::{
    config::Limits,
    process::{Output, ToolFailed},
    providers::{Attempt, BuildLog, BuildRequest, Builder, Exit, Images, JobRun, Jobs, Remnants},
};

use super::*;

mod buildx;
mod docker;

struct Never;

#[async_trait]
impl Launcher for Never {
    async fn run(&self, _: &Cmd) -> anyhow::Result<Output> {
        unreachable!()
    }
    async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
        unreachable!()
    }
}

const JOB: &str = "sandcastle_epic-a_demo_hello_migrate";

/// Writes the image ID a `buildx build` writes to its `--iidfile`.
fn write_iidfile(cmd: &Cmd) {
    if let Some(i) = cmd.args.iter().position(|a| a == "--iidfile") {
        std::fs::write(&cmd.args[i + 1], format!("{IMAGE}\n")).unwrap();
    }
}

const IMAGE: &str = "sha256:5d0da3dc976460b72c77d94c8a1ad043720b0416bfc16c52c45d4847e53fadb6";

/// A build of the context `<dir>/src/hello`, as an execution asks it.
fn request(dir: &std::path::Path) -> BuildRequest {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    BuildRequest {
        source: None,
        context: dir.join("src/hello"),
        dockerfile: "Dockerfile".into(),
        target: None,
        args: BTreeMap::new(),
        output: sandcastle_core::config::Output::Image,
        attempt: "0123456789abcdef0123456789abcdef".into(),
        inc: String::new(),
        destination: None,
        secrets: BTreeMap::new(),
    }
}

#[cfg(unix)]
#[test]
fn the_shipped_tofu_is_the_first_executable_on_path_made_absolute() {
    use std::os::unix::fs::PermissionsExt;
    let (plain, exe) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(plain.path().join("tofu"), "not executable").unwrap();
    let tofu = exe.path().join("tofu");
    std::fs::write(&tofu, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&tofu, std::fs::Permissions::from_mode(0o755)).unwrap();
    // the executable's directory as a relative entry, as `PATH` may hold
    let up: PathBuf = std::env::current_dir()
        .unwrap()
        .components()
        .skip(1)
        .map(|_| "..")
        .collect();
    let relative = up.join(exe.path().strip_prefix("/").unwrap());
    let path = std::env::join_paths([plain.path(), relative.as_path()]).unwrap();
    let found = find_in(&path, "tofu").unwrap();
    assert!(found.is_absolute(), "{}", found.display());
    assert_eq!(found.canonicalize().unwrap(), tofu.canonicalize().unwrap());
    assert_eq!(
        find_in(&std::env::join_paths([plain.path()]).unwrap(), "tofu"),
        None
    );
}

/// Answers `docker ps` with the job's container, `docker stop` with its
/// name, and `docker start` with output on both streams and the exit
/// code given; a build likewise. A `docker start --attach` of a
/// container a `stop` has not ended since the last start attaches to
/// that run, as Docker does with a running container: its output is the
/// old run's, not a new one's.
struct Scripted(std::sync::Mutex<Vec<Cmd>>, i32);

#[async_trait]
impl Launcher for Scripted {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        self.0.lock().unwrap().push(cmd.clone());
        if cmd.args[0] == "ps" {
            return Ok(Output {
                code: Some(0),
                stdout: format!(
                    "{} sandcastle_epic-a_demo_hello_migrate\n{} sandcastle_epic-a_demo_web\n",
                    "a".repeat(64),
                    "b".repeat(64)
                ),
                stderr: String::new(),
            });
        }
        if cmd.args[0] == "stop" {
            return Ok(Output {
                code: Some(0),
                stdout: format!("{}\n", cmd.args.last().unwrap()),
                stderr: String::new(),
            });
        }
        let cmds = self.0.lock().unwrap();
        let before = &cmds[..cmds.len() - 1];
        let starts = before.iter().filter(|c| c.args[0] == "start").count();
        let stops = before.iter().filter(|c| c.args[0] == "stop").count();
        drop(cmds);
        if cmd.args[0] == "start" && stops < starts {
            return Ok(Output {
                code: Some(0),
                stdout: "attached to the old run\n".into(),
                stderr: String::new(),
            });
        }
        Ok(Output {
            code: Some(self.1),
            stdout: format!("EARLY-STDOUT\n{}", "step\n".repeat(50)),
            stderr: "LATE-STDERR\n".into(),
        })
    }
    async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
        unreachable!()
    }
}

/// Records whether each command ran to its end (`run`, under the
/// child-lifetime policy of [`crate::process::tool`]) or was spawned.
#[derive(Default)]
struct Ways(std::sync::Mutex<Vec<(&'static str, String)>>);

#[async_trait]
impl Launcher for Ways {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        let program = cmd.program.display().to_string();
        self.0.lock().unwrap().push(("run", program));
        let stdout = match cmd.args[0].as_str() {
            "ps" => format!("{} {JOB}\n", "a".repeat(64)),
            _ => String::new(),
        };
        write_iidfile(cmd);
        Ok(Output {
            code: Some(0),
            stdout,
            stderr: String::new(),
        })
    }
    async fn spawn(&self, cmd: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
        let program = cmd.program.display().to_string();
        self.0.lock().unwrap().push(("spawn", program));
        process::identity(std::process::id())
    }
}

#[tokio::test]
async fn buildx_and_docker_run_as_tools_that_die_with_the_execution_and_converge_outlives_serve() {
    let ways = Arc::new(Ways::default());
    let buildx = Buildx {
        launcher: ways.clone(),
        binary: "buildx".into(),
        docker: "docker".into(),
        instance: "epic-a".into(),
        secrets: Arc::new(sandcastle_core::providers::NoSecrets),
    };
    let dir = tempfile::tempdir().unwrap();
    buildx.build(&request(dir.path())).await.unwrap();
    let jobs = DockerJobs {
        launcher: ways.clone(),
        binary: "docker".into(),
        instance: "epic-a".into(),
    };
    jobs.run("demo", JOB).await.unwrap();
    // `tofu` runs through the same `Launcher::run` (sandcastle-iac's tests).
    let logs = tempfile::tempdir().unwrap();
    let executor = LocalExecutor {
        launcher: ways.clone(),
        exe: "/state/epic-a/bin/sandcastle".into(),
        settings: "/state/epic-a/settings.yaml".into(),
        logs: logs.path().into(),
    };
    let id = executor
        .start("demo", 1, "demo.1.1.k", &[], &Limits::default())
        .await
        .unwrap();
    assert!(executor.alive(&id).await.unwrap());
    // the launch is recorded: found by its key, also once it is dead
    let found = executor.launched("demo.1.1.k").await.unwrap();
    assert_eq!(found, Launch::Execution(id));
    let ran: Vec<_> = ways.0.lock().unwrap().clone();
    let ran: Vec<_> = ran.iter().map(|(w, p)| (*w, p.as_str())).collect();
    assert_eq!(
        ran,
        [
            ("run", "buildx"),
            ("run", "docker"),
            ("run", "docker"),
            ("run", "docker"),
            ("spawn", "/state/epic-a/bin/sandcastle"),
        ]
    );
}

/// `serve` and every execution build their HTTP clients at start: with
/// the TLS backend oci-client brings into the workspace, each still
/// builds (a missing crypto provider panics there).
#[test]
fn the_http_clients_build() {
    HttpProber::new().unwrap();
    let _ = crate::registry::OciRegistry::new(Some("127.0.0.1:1".into()), "epic-a");
}

#[test]
fn the_converge_argv_names_the_settings_and_the_staging() {
    let executor = LocalExecutor {
        launcher: Arc::new(Never),
        exe: "/state/epic-a/bin/sandcastle".into(),
        settings: "/state/epic-a/settings.yaml".into(),
        logs: "/state/epic-a/data/logs".into(),
    };
    let cmd = executor.command("demo", 1, "demo.1.1.k", &Limits::default());
    assert_eq!(cmd.program, PathBuf::from("/state/epic-a/bin/sandcastle"));
    assert_eq!(
        cmd.args,
        [
            "converge",
            "--settings",
            "/state/epic-a/settings.yaml",
            "--name",
            "demo",
            "--seq",
            "1",
            "--launch",
            "demo.1.1.k",
            "--soft-timeout-ms",
            "3000000",
            "--hard-timeout-ms",
            "3600000",
        ]
    );
}

/// A launcher killed on entry to its spawn: it sees what a pass would
/// find of the launch then (the mark already on disk), and the spawn
/// never happens (it fails).
struct KilledAtSpawn {
    logs: PathBuf,
    seen: std::sync::Mutex<Option<Launch>>,
}

#[async_trait]
impl Launcher for KilledAtSpawn {
    async fn run(&self, _: &Cmd) -> anyhow::Result<Output> {
        unreachable!()
    }
    async fn spawn(&self, cmd: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
        let key = &cmd
            .args
            .windows(2)
            .find(|args| args[0] == "--launch")
            .unwrap()[1];
        let found = executor(Arc::new(Never), &self.logs).launched(key).await?;
        *self.seen.lock().unwrap() = Some(found);
        anyhow::bail!("the launcher was killed before the spawn")
    }
}

fn executor(launcher: Arc<dyn Launcher>, logs: &std::path::Path) -> LocalExecutor {
    LocalExecutor {
        launcher,
        exe: "/state/epic-a/bin/sandcastle".into(),
        settings: "/state/epic-a/settings.yaml".into(),
        logs: logs.into(),
    }
}

#[tokio::test]
async fn a_launch_is_marked_before_its_spawn_and_costs_its_start_from_then_on() {
    let data = tempfile::tempdir().unwrap();
    // not there yet: the first start creates it with `launches`
    let logs = &data.path().join("data/logs");
    // nothing in `launches` for the key: killed before the mark
    let never = executor(Arc::new(Never), logs);
    assert_eq!(
        never.launched("demo.1.1.k").await.unwrap(),
        Launch::NotBegun
    );
    let killed = Arc::new(KilledAtSpawn {
        logs: logs.clone(),
        seen: Mutex::default(),
    });
    let e = executor(killed.clone(), logs)
        .start("demo", 1, "demo.1.1.k", &[], &Limits::default())
        .await
        .unwrap_err();
    assert!(e.to_string().contains("killed"), "{e}");
    // the mark was on disk when the spawn began; with the spawn failed
    // after it, the start is still used
    assert_eq!(*killed.seen.lock().unwrap(), Some(Launch::Lost));
    assert_eq!(never.launched("demo.1.1.k").await.unwrap(), Launch::Lost);
    assert_eq!(
        never.launched("demo.1.1.other").await.unwrap(),
        Launch::NotBegun
    );
}

#[tokio::test]
async fn a_launch_cut_short_after_its_spawn_is_its_live_child_or_lost() {
    let logs = tempfile::tempdir().unwrap();
    let launches = logs.path().join("launches");
    std::fs::create_dir_all(&launches).unwrap();
    let executor = executor(Arc::new(Never), logs.path());
    // the windows after the spawn: the mark alone (killed before the
    // id record), the mark and its `.tmp` (killed before the rename)
    for tmp in [false, true] {
        for child in ["live", "killed", "absent"] {
            let key = format!("demo.1.{tmp}-{child}.{}", std::process::id());
            std::fs::write(launches.join(&key), "").unwrap();
            let mut spawned = (child != "absent").then(|| {
                let mut c = std::process::Command::new("sh")
                    .args(["-c", "echo; read _", "sh", "--launch", &key])
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .spawn()
                    .unwrap();
                // its line comes after its exec: until then its command
                // line is this test's and holds no key
                std::io::Read::read(c.stdout.as_mut().unwrap(), &mut [0]).unwrap();
                c
            });
            let id = spawned.as_ref().map(|c| process::identity(c.id()).unwrap());
            if tmp {
                let id = id.clone().unwrap_or_else(|| "4194304@1".into());
                std::fs::write(launches.join(format!("{key}.tmp")), id).unwrap();
            }
            if child == "killed" {
                let c = spawned.as_mut().unwrap();
                c.kill().unwrap();
                c.wait().unwrap();
            }
            let expected = match child {
                "live" => Launch::Execution(id.unwrap()),
                _ => Launch::Lost,
            };
            let found = executor.launched(&key).await.unwrap();
            assert_eq!(found, expected, "{key}");
            if let Some(mut c) = spawned.filter(|_| child == "live") {
                drop(c.stdin.take());
                c.wait().unwrap();
            }
        }
    }
}
