//! `scripts/ci.sh`, the `ci` entry point, with doubles for `cargo` and for `sleep`, the clock of its
//! watchdog: the test decides when the deadline comes, and nothing waits for real time. The test
//! tasks of `mise.toml` go through it to the built xtask; the xtask's own `ci` is in `gate`.

mod gate;
mod release;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::RwLock;

struct Run {
    out: Output,
    /// What the doubles were called with, one call per line.
    log: String,
}

impl Run {
    fn stdout(&self) -> String {
        String::from_utf8_lossy(&self.out.stdout).into_owned()
    }
}

/// `cmd`'s output as [`Command::output`] gives it, started under [`FORKS`]: `spawn` returns once
/// the child has exec'd, so it holds no double's descriptor after.
fn output(cmd: &mut Command) -> Output {
    let child = {
        let _starting = FORKS.read().unwrap();
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    child.wait_with_output().unwrap()
}

/// What the `git` double answers for `HEAD`: the commit `ci.sh` names in its last line.
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

/// A `git` that answers `rev-parse` with [`SHA`] and `status` with a clean tree.
fn git_double(dir: &Path) {
    script(
        dir,
        "git",
        &format!(
            "case \"$1\" in rev-parse) echo {SHA} ;; status) ;; ls-files) cat \"$TRACKED\" ;; diff) cat \"$DIFF\" ;; *) exit 1 ;; esac\n"
        ),
    );
}

/// Held for writing while a double is written, and for reading while a process starts. The tests
/// share one process under raw `cargo test`: a child forked while another test holds a double open
/// for writing keeps that descriptor until its exec, and the double's own exec then fails with
/// ETXTBSY ("Text file busy").
static FORKS: RwLock<()> = RwLock::new(());

fn script(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    {
        let _writing = FORKS.write().unwrap();
        fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// `build`: what the `cargo build` double does. `deadline`: the watchdog's `sleep` returns, the
/// budget having passed, once the build has written a line to the fifo `$READY`; otherwise it
/// outlasts any test, so only a kill ends it.
fn ci(case: &str, build: &str, deadline: bool) -> Run {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("sandcastle-ci-{}-{case}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let log = dir.join("log");
    let ready = dir.join("ready");
    assert!(output(Command::new("mkfifo").arg(&ready)).status.success());
    script(
        &bin,
        "cargo",
        &format!("echo \"cargo $*\" >> \"$LOG\"\n{build}\n"),
    );
    let clock = if deadline {
        // opening the fifo blocks until the build opens it: the deadline comes to a running build
        "read _ < \"$READY\"\necho \"sleep $*\" >> \"$LOG\"\n"
    } else {
        "echo \"sleep $*\" >> \"$LOG\"\nPATH=$REAL_PATH exec sleep 600\n"
    };
    script(&bin, "sleep", clock);
    git_double(&bin);
    let real_path = std::env::var("PATH").unwrap();
    // `output` reads stdout to its end: it returns only once nothing the run started holds it open
    let out = output(
        Command::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/ci.sh"))
            .env("PATH", format!("{}:{real_path}", bin.display()))
            .env("REAL_PATH", &real_path)
            .env("LOG", &log)
            .env("READY", &ready)
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .env("CI_BUDGET_SECONDS", "7")
            .env_remove("SANDCASTLE_CI_START"),
    );
    let log = fs::read_to_string(&log).unwrap_or_default();
    let _ = fs::remove_dir_all(&dir);
    Run { out, log }
}

#[test]
fn an_unfinished_build_of_the_runner_is_stopped_at_the_run_deadline() {
    // the build never ends by itself, and a process it started holds stdout open before it is ready
    let run = ci(
        "deadline",
        "PATH=$REAL_PATH sleep 600 &\necho > \"$READY\"\nwait",
        true,
    );
    // the watchdog's deadline is the whole budget, counted from the start of the entry point
    assert_eq!(run.log, "cargo build -q --locked -p xtask\nsleep 7\n");
    assert_eq!(run.out.status.code(), Some(1));
    assert_eq!(
        run.stdout(),
        format!(
            "ci: stopped at CI_BUDGET_SECONDS=7 (building the xtask)\nci: commit {SHA}, exit 1\n"
        )
    );
}

#[test]
fn a_failed_build_of_the_runner_fails_the_run_and_stops_the_watchdog() {
    let run = ci("fail", "exit 101", false);
    assert_eq!(run.out.status.code(), Some(1));
    assert_eq!(
        run.stdout(),
        format!("ci: building the xtask failed (exit 101)\nci: commit {SHA}, exit 1\n")
    );
}

#[test]
fn a_built_runner_takes_over_with_the_start_of_the_entry_point() {
    let xtask = r#"mkdir -p "$CARGO_TARGET_DIR/debug"
printf '#!/bin/sh\necho "xtask $* $SANDCASTLE_CI_START"\n' > "$CARGO_TARGET_DIR/debug/xtask"
chmod +x "$CARGO_TARGET_DIR/debug/xtask""#;
    let run = ci("ok", xtask, false);
    assert_eq!(run.out.status.code(), Some(0), "{}", run.stdout());
    let stdout = run.stdout();
    let start = stdout.strip_prefix("xtask ci ").unwrap().trim_end();
    assert!(start.parse::<u64>().is_ok(), "{stdout}");
}

#[test]
fn a_budget_that_is_not_a_number_of_seconds_is_refused() {
    let out = output(
        Command::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/ci.sh"))
            .env("CI_BUDGET_SECONDS", "5m"),
    );
    assert_eq!(out.status.code(), Some(2));
}

/// The test task `task` of `mise.toml` with `args`, run as mise runs it (its arguments after its
/// command) from the repository: `scripts/ci.sh` with doubles for `git` and `cargo`, whose build
/// puts the real xtask in place and whose test build names one test binary, a double listing the
/// tests `hangs` (it never ends) and `quick` (it passes) under the filter. The output, and the
/// calls of `cargo` and of the test binary.
fn task(task: &str, args: &[&str]) -> (Output, String) {
    let mise: toml::Table =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../mise.toml"))
            .unwrap()
            .parse()
            .unwrap();
    let run = mise["tasks"][task]["run"].as_str().unwrap().to_owned();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let exe = root.join("it-test");
    script(
        root,
        "it-test",
        "echo \"it $*\" >> \"$LOG\"\ncase \"$1\" in\n--list) printf 'hangs: test\\nquick: test\\n' | grep -F -- \"$4\" ;;\n*) [ \"$2\" = quick ] || PATH=$REAL_PATH exec sleep 600 ;;\nesac\n",
    );
    let artifact = serde_json::json!({
        "reason": "compiler-artifact",
        "profile": {"test": true},
        "executable": exe,
        "manifest_path": root.join("Cargo.toml"),
        "target": {"name": "it"},
    });
    script(
        &bin,
        "cargo",
        &format!(
            "echo \"cargo $*\" >> \"$LOG\"\ncase \"$1\" in\nbuild) mkdir -p \"$CARGO_TARGET_DIR/debug\" && cp \"$XTASK\" \"$CARGO_TARGET_DIR/debug/xtask\" ;;\ntest) echo '{artifact}' ;;\n*) exit 1 ;;\nesac\n"
        ),
    );
    git_double(&bin);
    let real_path = std::env::var("PATH").unwrap();
    let log = root.join("log");
    let out = output(
        Command::new("sh")
            .args(["-c", &format!("{run} \"$@\""), "sh"])
            .args(args)
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(".."))
            .env("PATH", format!("{}:{real_path}", bin.display()))
            .env("REAL_PATH", &real_path)
            .env("LOG", &log)
            .env("XTASK", env!("CARGO_BIN_EXE_xtask"))
            .env("CARGO", bin.join("cargo"))
            .env("CARGO_TARGET_DIR", root.join("target"))
            .env("TEST_BUDGET_SECONDS", "1")
            .env_remove("CI_BUDGET_SECONDS")
            .env_remove("SANDCASTLE_CI_START"),
    );
    (out, fs::read_to_string(&log).unwrap())
}

#[test]
fn a_test_task_kills_a_test_at_its_budget_and_fails() {
    let (out, log) = task("test:unit", &["hang"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert!(
        stdout.starts_with("TIMEOUT it::hangs: reached TEST_BUDGET_SECONDS=1\n"),
        "{stdout}"
    );
    assert!(stdout.contains("\nci: 0 passed, 1 failed in "), "{stdout}");
    assert!(
        stdout.ends_with(&format!("\nci: commit {SHA}, exit 1\n")),
        "{stdout}"
    );
    // the gate's build, cargo's selection of the task, the filter given to the listing
    assert_eq!(
        log,
        "cargo build -q --locked -p xtask\n\
         cargo test --workspace --locked --quiet --no-run --message-format=json --lib --bins\n\
         it --list --format terse hang\n\
         it --exact hangs --test-threads=1\n"
    );
}

#[test]
fn the_acceptance_task_runs_the_tests_its_filter_names() {
    let (out, log) = task("test:acceptance", &["quick"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}");
    assert!(stdout.starts_with("ok   it::quick ("), "{stdout}");
    assert!(stdout.contains("\nci: 1 passed, 0 failed in "), "{stdout}");
    assert!(log.contains("--message-format=json --test it\n"), "{log}");
}

#[test]
fn a_test_task_without_a_filter_is_refused() {
    for name in ["test:unit", "test:acceptance"] {
        for args in [&[][..], &[""]] {
            let (out, log) = task(name, args);
            assert_eq!(out.status.code(), Some(2));
            assert_eq!(
                String::from_utf8_lossy(&out.stderr),
                format!(
                    "xtask: {name} needs a filter: the whole suite runs in the gate, ./scripts/ci.sh\n"
                )
            );
            assert_eq!(out.stdout, b"");
            // the xtask was built, and no test
            assert_eq!(log, "cargo build -q --locked -p xtask\n");
        }
    }
}
