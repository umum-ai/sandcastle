//! `scripts/ci.sh`, the `ci` entry point, with doubles for `cargo` and for `sleep`, the clock of its
//! watchdog: the test decides when the deadline comes, and nothing waits for real time. And the
//! built xtask's `ci` on a workspace of its own, with doubles for `cargo` and `git`.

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

/// What the `git` double answers for `HEAD`: the commit `ci.sh` names in its last line.
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

/// A `git` that answers `rev-parse` with [`SHA`] and `status` with a clean tree.
fn git_double(dir: &Path) {
    script(
        dir,
        "git",
        &format!(
            "case \"$1\" in rev-parse) echo {SHA} ;; status) ;; ls-files) cat \"$TRACKED\" ;; *) exit 1 ;; esac\n"
        ),
    );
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
    git_double(&bin);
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
    let out = Command::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/ci.sh"))
        .env("CI_BUDGET_SECONDS", "5m")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn the_runner_refuses_a_member_without_the_workspace_lints_before_any_check() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let bin = root.join("bin");
    for path in [&bin, &root.join("good/src"), &root.join("bad/src")] {
        fs::create_dir_all(path).unwrap();
    }
    // a workspace cargo itself accepts: each package has a target
    for member in ["good", "bad"] {
        fs::write(root.join(member).join("src/lib.rs"), "").unwrap();
    }
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"good\", \"bad\"]\nresolver = \"3\"\n\n[workspace.lints.clippy]\npedantic = \"warn\"\n",
    )
    .unwrap();
    let package =
        |name| format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n");
    let good = root.join("good/Cargo.toml");
    let bad = root.join("bad/Cargo.toml");
    fs::write(&good, package("good") + "\n[lints]\nworkspace = true\n").unwrap();
    // the text is there, but under another table: not the member's lints
    fs::write(
        &bad,
        package("bad") + "\n[package.metadata]\nlints.workspace = true\n",
    )
    .unwrap();
    // what `cargo metadata --no-deps` answers for this workspace, in the part the runner reads
    let metadata = serde_json::json!({"packages": [
        {"name": "good", "manifest_path": good},
        {"name": "bad", "manifest_path": bad},
        suite(&good),
    ]});
    fs::write(root.join("metadata.json"), metadata.to_string()).unwrap();
    fs::write(root.join("tracked"), "").unwrap();
    let log = root.join("log");
    script(
        &bin,
        "cargo",
        "echo \"cargo $*\" >> \"$LOG\"\n[ \"$1\" = metadata ] && cat \"$METADATA\"\n",
    );
    git_double(&bin);
    let out = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("ci")
        .current_dir(root)
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .env("CARGO", bin.join("cargo"))
        .env("LOG", &log)
        .env("METADATA", root.join("metadata.json"))
        .env("TRACKED", root.join("tracked"))
        .env_remove("SANDCASTLE_CI_START")
        .env_remove("CI_BUDGET_SECONDS")
        .env_remove("TEST_BUDGET_SECONDS")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert_eq!(
        stdout,
        format!(
            "ci: member `bad` ({}) does not set lints.workspace = true\nci: commit {SHA}, exit 1\n",
            bad.display()
        )
    );
    // the members query was the only call: no fmt, clippy or test ran
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        "cargo metadata --format-version 1 --no-deps --locked\n"
    );
}

/// The members query's entry of the `gcp` adapter with its contract suite as the gate wants it
/// (an example the tests do not run), its manifest `manifest`: the runner's contract check passes.
fn suite(manifest: &Path) -> serde_json::Value {
    serde_json::json!({"name": "sandcastle-gcp", "manifest_path": manifest, "targets": [
        {"kind": ["example"], "name": "contract", "test": false, "src_path": "/w/examples/contract/main.rs"},
    ]})
}

/// Writes `n` lines to `path` under `root`, its directories created.
fn lines(root: &Path, path: &str, n: usize) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "line\n".repeat(n)).unwrap();
}

/// The built xtask's `ci` in the workspace at `root`, whose members `a` and `b` take the
/// workspace's lints, with doubles for `git` (it lists `tracked` as the repository's files) and
/// `cargo` (it answers the members query with their metadata, and fails every other call): its
/// output and the calls of `cargo`.
fn xtask_ci(root: &Path, tracked: &[&str]) -> (Output, String) {
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let mut packages = Vec::new();
    for name in ["a", "b"] {
        let manifest = root.join(name).join("Cargo.toml");
        fs::create_dir_all(root.join(name)).unwrap();
        let package = format!("[package]\nname = \"{name}\"\n\n[lints]\nworkspace = true\n");
        fs::write(&manifest, package).unwrap();
        packages.push(serde_json::json!({"name": name, "manifest_path": manifest}));
    }
    packages.push(suite(&root.join("a/Cargo.toml")));
    let metadata = serde_json::json!({ "packages": packages });
    fs::write(root.join("metadata.json"), metadata.to_string()).unwrap();
    let listed: String = tracked.iter().flat_map(|p| [*p, "\0"]).collect();
    fs::write(root.join("tracked"), listed).unwrap();
    let log = root.join("log");
    script(
        &bin,
        "cargo",
        "echo \"cargo $*\" >> \"$LOG\"\n[ \"$1\" = metadata ] && cat \"$METADATA\"\n",
    );
    git_double(&bin);
    let out = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("ci")
        .current_dir(root)
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .env("CARGO", bin.join("cargo"))
        .env("LOG", &log)
        .env("METADATA", root.join("metadata.json"))
        .env("TRACKED", root.join("tracked"))
        .env_remove("SANDCASTLE_CI_START")
        .env_remove("CI_BUDGET_SECONDS")
        .env_remove("TEST_BUDGET_SECONDS")
        .output()
        .unwrap();
    (out, fs::read_to_string(&log).unwrap())
}

#[test]
fn the_runner_refuses_every_tracked_file_over_500_lines_before_any_check() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    lines(root, "a/src/lib.rs", 501);
    lines(root, "scripts/stack.sh", 640);
    lines(root, "docs/long.md", 700);
    lines(root, "target/untracked.log", 900);
    let tracked = ["a/src/lib.rs", "scripts/stack.sh", "docs/long.md"];
    let (out, log) = xtask_ci(root, &tracked);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert_eq!(
        stdout,
        format!(
            "ci: a/src/lib.rs has 501 lines, over the limit of 500\n\
             ci: docs/long.md has 700 lines, over the limit of 500\n\
             ci: scripts/stack.sh has 640 lines, over the limit of 500\n\
             ci: commit {SHA}, exit 1\n"
        )
    );
    // the members query was the only call: no fmt, clippy or test ran
    assert_eq!(
        log,
        "cargo metadata --format-version 1 --no-deps --locked\n"
    );
}

#[test]
fn the_runner_passes_500_lines_the_exceptions_and_untracked_files_on_to_fmt() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    lines(root, "a/src/lib.rs", 500);
    lines(root, "Cargo.lock", 4000);
    lines(root, "docs/PRD.md", 912);
    lines(root, "b/README.md", 900);
    let (out, log) = xtask_ci(root, &["a/src/lib.rs", "Cargo.lock", "docs/PRD.md"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("over the limit"), "{stdout}");
    // the double's fmt fails: the run got past the length check to it, and stopped there
    assert_eq!(
        log,
        "cargo metadata --format-version 1 --no-deps --locked\ncargo fmt --all --check\n"
    );
}
