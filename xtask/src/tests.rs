//! The unit tests of the xtask: the supervision of a check under its budgets, the capture of its
//! output, the budgets read, and a run of the gate whose budget ends among its tests.

use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::supervise::{CAPTURES, Group, Proc, capture_file, supervise};

/// Time is controlled by the test: `sleep` only advances `now`.
struct FakeClock(Mutex<Duration>);
impl Clock for FakeClock {
    fn now(&self) -> Duration {
        *self.0.lock().unwrap()
    }
    fn sleep(&self, d: Duration) {
        *self.0.lock().unwrap() += d;
    }
}

/// Ends with `success` at `ends_at` (never when `None`); records the clock time of the kill.
struct FakeProc<'a> {
    clock: &'a FakeClock,
    ends_at: Option<(Duration, bool)>,
    killed_at: Option<Duration>,
}
impl Proc for FakeProc<'_> {
    fn try_wait(&mut self) -> io::Result<Option<bool>> {
        Ok(self
            .ends_at
            .filter(|(t, _)| *t <= self.clock.now())
            .map(|(_, ok)| ok))
    }
    fn kill(&mut self) -> io::Result<()> {
        self.killed_at = Some(self.clock.now());
        Ok(())
    }
}

const POLL: Duration = Duration::from_millis(20);
const fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn go(
    start: Duration,
    deadline: Duration,
    ends_at: Option<(Duration, bool)>,
) -> (Outcome, Option<Duration>) {
    let clock = FakeClock(Mutex::new(start));
    let mut p = FakeProc {
        clock: &clock,
        ends_at,
        killed_at: None,
    };
    (
        supervise(&mut p, deadline, &clock, POLL).unwrap(),
        p.killed_at,
    )
}

#[test]
fn test_is_killed_at_exactly_its_budget() {
    let (budget, start) = (s(20), s(5));
    // one poll before the budget it still runs (ends there: not killed) ...
    let (o, killed) = go(
        start,
        test_deadline(start, budget, s(300)),
        Some(((start + budget).saturating_sub(POLL), true)),
    );
    assert_eq!((o, killed), (Outcome::Passed, None));
    // ... and when it never ends, the kill happens at the budget, not a poll later
    let (o, killed) = go(start, test_deadline(start, budget, s(300)), None);
    assert_eq!((o, killed), (Outcome::TimedOut, Some(start + budget)));
}

#[test]
fn run_deadline_cuts_a_test_short() {
    let start = s(290);
    assert_eq!(test_deadline(start, s(20), s(300)), s(300));
    let (o, killed) = go(start, test_deadline(start, s(20), s(300)), None);
    assert_eq!((o, killed), (Outcome::TimedOut, Some(s(300))));
}

#[test]
fn an_exit_right_at_a_deadline_has_reached_it() {
    // the test budget
    let (o, killed) = go(
        s(5),
        test_deadline(s(5), s(20), s(300)),
        Some((s(25), true)),
    );
    assert_eq!((o, killed), (Outcome::TimedOut, Some(s(25))));
    // the run budget
    let (o, killed) = go(
        s(290),
        test_deadline(s(290), s(20), s(300)),
        Some((s(300), true)),
    );
    assert_eq!((o, killed), (Outcome::TimedOut, Some(s(300))));
}

#[test]
fn the_run_deadline_counts_from_the_entry_point_and_stops_a_compilation() {
    let epoch = |n| UNIX_EPOCH + s(n);
    assert_eq!(spent_before(None, epoch(1040)), Ok(s(0)));
    assert_eq!(spent_before(Some("1000"), epoch(1040)), Ok(s(40)));
    assert_eq!(spent_before(Some("2000"), epoch(1040)), Ok(s(0)));
    assert!(spent_before(Some("x"), epoch(1040)).is_err());
    // 40s went into building the xtask; a `cargo clippy` that is still compiling at the
    // deadline is killed exactly at 300s after the entry point started
    let before = spent_before(Some("1000"), epoch(1040)).unwrap();
    let (o, killed) = go(before, s(300), None);
    assert_eq!((o, killed), (Outcome::TimedOut, Some(s(300))));
    // a build that used the whole budget leaves the first check no time at all
    assert_eq!(
        go(s(300), s(300), Some((s(301), true))),
        (Outcome::TimedOut, Some(s(300)))
    );
}

#[test]
fn a_kill_stops_what_the_check_started() {
    use std::io::Read;
    // `sleep` holds the pipe open: EOF comes only once it is gone too
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "sleep 60 & wait"]).stdout(Stdio::piped());
    let mut group = Group::spawn(&mut cmd).unwrap();
    let mut stdout = group.0.stdout.take().unwrap();
    group.kill().unwrap();
    let mut rest = Vec::new();
    stdout.read_to_end(&mut rest).unwrap();
}

#[test]
fn a_capture_file_is_new_and_leaves_what_an_earlier_process_left() {
    use std::io::{Read, Seek, Write};
    let dir = tempfile::tempdir().unwrap();
    // an earlier process of this pid left files under the next names this one would take
    let next = CAPTURES.load(SeqCst);
    let seeded: Vec<_> = (next..next + 3)
        .map(|n| {
            let name = format!("xtask-{}-{n}", std::process::id());
            fs::write(dir.path().join(&name), format!("seeded {n}")).unwrap();
            name
        })
        .collect();
    let mut file = capture_file(dir.path()).unwrap();
    file.write_all(b"mine").unwrap();
    file.seek(io::SeekFrom::Start(0)).unwrap();
    let mut out = String::new();
    file.read_to_string(&mut out).unwrap();
    assert_eq!(out, "mine");
    // the seeded files are as they were, and the capture left no file of its own
    let mut left: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, seeded);
    for (n, name) in (next..).zip(&seeded) {
        let text = fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!(text, format!("seeded {n}"));
    }
}

#[test]
fn finished_process_is_not_killed() {
    assert_eq!(go(s(0), s(20), Some((s(3), true))), (Outcome::Passed, None));
    assert_eq!(
        go(s(0), s(20), Some((s(3), false))),
        (Outcome::Failed, None)
    );
}

#[test]
fn budget_parsing() {
    assert_eq!(budget(None, 20), Ok(s(20)));
    assert_eq!(budget(Some("5"), 20), Ok(s(5)));
    assert!(budget(Some("0"), 20).is_err());
    assert!(budget(Some("x"), 20).is_err());
}

/// Stands ten seconds before the run's deadline until the file is there, and then at it.
struct OverOnce(PathBuf);
impl Clock for OverOnce {
    fn now(&self) -> Duration {
        if self.0.exists() { s(300) } else { s(290) }
    }
    /// The processes it waits for are real: they get the machine meanwhile.
    fn sleep(&self, _: Duration) {
        thread::sleep(Duration::from_millis(1));
    }
}

/// The gate's checks in the workspace `root`, whose `bin` the process has ahead on its `PATH` with
/// the doubles written here. Of its two tests `hangs` ends the budget once the gate has seen the end
/// of `fails`, and runs on.
fn ci_stopped_among_its_tests(root: &Path) -> Verdict {
    let package = |name, suite| {
        serde_json::json!({"name": name, "manifest_path": root.join("Cargo.toml"), "targets": [
            {"kind": ["example"], "name": suite, "test": false, "src_path": ""},
        ]})
    };
    let packages = [
        package("sandcastle-gcp", "contract"),
        package("sandcastle-cli", "e2e"),
    ];
    let artifact = serde_json::json!({
        "reason": "compiler-artifact",
        "profile": {"test": true},
        "executable": root.join("bin/it"),
        "manifest_path": root.join("Cargo.toml"),
        "target": {"name": "it"},
    });
    let cargo = "case \"$*\" in metadata*) cat metadata ;; *--no-run*) cat artifact ;; \
                 clippy*) echo 'error: a finding'; exit 101 ;; esac";
    let test = "case \"$2\" in
        --format) printf 'fails: test\\nhangs: test\\n' ;;
        fails) echo $$ >started && mv started pid; echo 'what it found'; exit 1 ;;
        hangs) while [ ! -e pid ] || kill -0 \"$(cat pid)\" 2>&-; do sleep 0.01; done
            : >over; exec sleep 600 ;;
        esac";
    fs::create_dir(root.join("bin")).unwrap();
    for (file, text) in [
        ("Cargo.toml", "lints.workspace = true\n"),
        ("long.md", &"line\n".repeat(501)),
        (
            "metadata",
            &serde_json::json!({ "packages": packages }).to_string(),
        ),
        ("artifact", &artifact.to_string()),
        (
            "bin/git",
            "#!/bin/sh\n[ \"$1\" != ls-files ] || printf long.md\n",
        ),
        ("bin/cargo", &format!("#!/bin/sh\n{cargo}\n")),
        ("bin/mise", "#!/bin/sh\nexit 0\n"),
        ("bin/prek", "#!/bin/sh\necho 'the hooks ran'\n"),
        ("bin/it", &format!("#!/bin/sh\n{test}\n")),
    ] {
        let path = root.join(file);
        fs::write(&path, text).unwrap();
        if file.starts_with("bin/") {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    gate::ci(&OverOnce(root.join("over")), s(20), s(300))
}

/// The gate runs in this test again, a process of its own: it prints what it tells, and takes its
/// tools from its environment.
#[test]
fn a_run_stopped_among_its_tests_tells_what_it_found_and_what_it_did_not_judge() {
    if let Some(root) = std::env::var_os("STOPPED_GATE") {
        assert!(ci_stopped_among_its_tests(Path::new(&root)) == Verdict::Stopped);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--nocapture", "--test-threads=1", "--exact"])
        .arg("tests::a_run_stopped_among_its_tests_tells_what_it_found_and_what_it_did_not_judge")
        .current_dir(dir.path())
        .env("STOPPED_GATE", dir.path())
        .env("CARGO", bin.join("cargo"))
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .output()
        .unwrap();
    let told = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success(), "{told}");
    for line in [
        "ci: long.md has 501 lines, over the limit of 500\n",
        "\nFAIL it::fails\nwhat it found\n",
        "\nTIMEOUT it::hangs: reached CI_BUDGET_SECONDS=300\n",
        "\nerror: a finding\nci: clippy found the warnings above\n\
         ci: refused by: the file lengths, clippy\n\
         ci: not judged in full: the tests, the commit hooks, clippy's fixes\n",
    ] {
        assert!(told.contains(line), "{line}: {told}");
    }
    assert!(!told.contains("the hooks ran"), "{told}");
}
