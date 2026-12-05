//! `scripts/ci.sh`, the `ci` entry point, with doubles for `cargo` and for `sleep`, the clock of its
//! watchdog: the test decides when the deadline comes, and nothing waits for real time.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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

fn script(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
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
    assert!(
        Command::new("mkfifo")
            .arg(&ready)
            .status()
            .unwrap()
            .success()
    );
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
    let real_path = std::env::var("PATH").unwrap();
    // `output` reads stdout to its end: it returns only once nothing the run started holds it open
    let out = Command::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/ci.sh"))
        .env("PATH", format!("{}:{real_path}", bin.display()))
        .env("REAL_PATH", &real_path)
        .env("LOG", &log)
        .env("READY", &ready)
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .env("CI_BUDGET_SECONDS", "7")
        .env_remove("SANDCASTLE_CI_START")
        .output()
        .unwrap();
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
        "ci: stopped at CI_BUDGET_SECONDS=7 (building the xtask)\n"
    );
}

#[test]
fn a_failed_build_of_the_runner_fails_the_run_and_stops_the_watchdog() {
    let run = ci("fail", "exit 101", false);
    assert_eq!(run.out.status.code(), Some(1));
    assert_eq!(run.stdout(), "ci: building the xtask failed (exit 101)\n");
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
    let out = Command::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/ci.sh"))
        .env("CI_BUDGET_SECONDS", "5m")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}
