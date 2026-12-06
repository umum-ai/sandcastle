//! `scripts/ci.sh` (the `ci` of t3.json and of the GitHub workflow) builds the xtask under a watchdog
//! with the run budget, then runs `xtask ci`: the project's checks under two time budgets, the same
//! locally and on GitHub.
//!
//! - one test runs at most `TEST_BUDGET_SECONDS` (default 20); a test that reaches it is killed and fails;
//! - the whole run (compilation included) takes at most `CI_BUDGET_SECONDS` (default 300), counted from
//!   `SANDCASTLE_CI_START`, the second `scripts/ci.sh` started, so the build of the xtask itself counts;
//!   at the deadline the running check is killed with its process group and the run fails.
//!
//! Every check and every test runs as its own process group, tests in parallel, so each one can be
//! killed alone, with whatever it started (a `cargo` with its `rustc`s).
//!
//! Before any check, every member of the workspace must take the workspace's lints ([`members`]).
//! The run's last line names the commit it ran on and its exit status; the line before it, once
//! the tests ran, their count.

mod members;

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering::SeqCst};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub trait Clock {
    /// Time since the xtask started.
    fn now(&self) -> Duration;
    fn sleep(&self, d: Duration);
}

pub trait Proc {
    /// `Some(success)` once the process has ended.
    ///
    /// # Errors
    ///
    /// When the process's status cannot be read.
    fn try_wait(&mut self) -> io::Result<Option<bool>>;
    /// Kills the process and waits for its end.
    ///
    /// # Errors
    ///
    /// When the process cannot be waited for.
    fn kill(&mut self) -> io::Result<()>;
}

/// `now` counts from the start of the entry point: `before` had passed when `since` was taken.
struct RealClock {
    since: Instant,
    before: Duration,
}

impl Clock for RealClock {
    fn now(&self) -> Duration {
        self.before + self.since.elapsed()
    }
    fn sleep(&self, d: Duration) {
        thread::sleep(d);
    }
}

/// Time already spent when the xtask starts, from `SANDCASTLE_CI_START` (whole seconds since the epoch;
/// rounding down only moves the deadline earlier). Unset: the xtask was started directly, nothing spent.
///
/// # Errors
///
/// When the value is not a whole number of seconds.
pub fn spent_before(start: Option<&str>, now: SystemTime) -> Result<Duration, String> {
    let Some(start) = start else {
        return Ok(Duration::ZERO);
    };
    let secs = start.parse::<u64>().map_err(|_| {
        format!("SANDCASTLE_CI_START must be seconds since the epoch, got {start:?}")
    })?;
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    Ok(now.saturating_sub(Duration::from_secs(secs)))
}

/// A check running as the leader of its own process group.
struct Group(Child);

/// The groups alive now, for the signal handler: a slot is a pgid or 0.
static GROUPS: [AtomicI32; 512] = [const { AtomicI32::new(0) }; 512];

impl Group {
    fn spawn(cmd: &mut Command) -> io::Result<Self> {
        let child = cmd.process_group(0).spawn()?;
        let pid = i32::try_from(child.id()).map_err(io::Error::other)?;
        // more groups than slots only means an interrupt may miss one
        let _ = GROUPS
            .iter()
            .find(|slot| slot.compare_exchange(0, pid, SeqCst, SeqCst).is_ok());
        Ok(Self(child))
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let pid = self.0.id().cast_signed();
        let _ = GROUPS
            .iter()
            .find(|slot| slot.compare_exchange(pid, 0, SeqCst, SeqCst).is_ok());
    }
}

impl Proc for Group {
    fn try_wait(&mut self) -> io::Result<Option<bool>> {
        Ok(self.0.try_wait()?.map(|s| s.success()))
    }
    fn kill(&mut self) -> io::Result<()> {
        // the leader is not reaped yet, so its pid still names the group
        // SAFETY: kill(2) with a negative pid signals that process group and touches no memory.
        unsafe { libc::kill(-self.0.id().cast_signed(), libc::SIGKILL) };
        self.0.wait().map(drop)
    }
}

/// On SIGINT, SIGTERM or SIGHUP the running groups die with the xtask instead of running on.
extern "C" fn on_signal(signal: libc::c_int) {
    for slot in &GROUPS {
        let pid = slot.load(SeqCst);
        if pid != 0 {
            // SAFETY: kill(2) and _exit(2) are async-signal-safe.
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
    }
    // SAFETY: as above.
    unsafe { libc::_exit(128 + signal) }
}

fn kill_groups_on_signals() {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only uses atomics and async-signal-safe calls.
        unsafe { libc::signal(signal, on_signal as *const () as libc::sighandler_t) };
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    Failed,
    TimedOut,
}

/// Polls `p` every `poll` until it ends before the deadline; at `clock.now() >= deadline` it is
/// killed and has timed out, also when it ended right then: reaching the budget fails.
///
/// # Errors
///
/// When `p`'s status cannot be read or its kill fails.
pub fn supervise(
    p: &mut dyn Proc,
    deadline: Duration,
    clock: &dyn Clock,
    poll: Duration,
) -> io::Result<Outcome> {
    loop {
        let now = clock.now();
        if now >= deadline {
            p.kill()?;
            return Ok(Outcome::TimedOut);
        }
        if let Some(ok) = p.try_wait()? {
            return Ok(if ok { Outcome::Passed } else { Outcome::Failed });
        }
        clock.sleep(poll.min(deadline.saturating_sub(now))); // never overshoot the deadline
    }
}

/// A test stops at its own budget or at the run deadline, whichever comes first.
#[must_use]
pub fn test_deadline(start: Duration, test_budget: Duration, ci_deadline: Duration) -> Duration {
    (start + test_budget).min(ci_deadline)
}

/// Whole seconds from an env var value, `default` when unset.
///
/// # Errors
///
/// When the value is zero or not a whole number.
pub fn budget(var_value: Option<&str>, default: u64) -> Result<Duration, String> {
    match var_value.map_or(Ok(default), str::parse::<u64>) {
        Ok(s) if s > 0 => Ok(Duration::from_secs(s)),
        _ => Err(format!(
            "budget must be a positive number of seconds, got {var_value:?}"
        )),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Capture {
    None,
    Stdout,
    Both,
}

/// The number of the next name [`capture_file`] tries.
static CAPTURES: AtomicUsize = AtomicUsize::new(0);

/// A new file in `dir` for a child's output, unlinked at once: never one an earlier process of the
/// same pid left (its name is skipped, its bytes untouched), read through its handle, and nothing
/// of it outlives the run.
fn capture_file(dir: &std::path::Path) -> io::Result<File> {
    loop {
        let path = dir.join(format!(
            "xtask-{}-{}",
            std::process::id(),
            CAPTURES.fetch_add(1, SeqCst)
        ));
        let opened = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path);
        match opened {
            Ok(out) => {
                fs::remove_file(&path)?;
                return Ok(out);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
}

/// Runs `cmd` under `deadline`; captured output goes to a temp file, so a chatty child never blocks.
fn run(
    cmd: &mut Command,
    capture: Capture,
    deadline: Duration,
    clock: &dyn Clock,
) -> io::Result<(Outcome, String)> {
    let file = if capture == Capture::None {
        None
    } else {
        let out = capture_file(&std::env::temp_dir())?;
        if capture == Capture::Both {
            cmd.stderr(out.try_clone()?);
        }
        cmd.stdout(out.try_clone()?);
        Some(out)
    };
    let mut group = Group::spawn(cmd)?;
    let outcome = supervise(&mut group, deadline, clock, Duration::from_millis(20))?;
    drop(group);
    let mut out = Vec::new();
    if let Some(mut file) = file {
        file.seek(io::SeekFrom::Start(0))?;
        file.read_to_end(&mut out)?;
    }
    Ok((outcome, String::from_utf8_lossy(&out).into_owned()))
}

fn cargo(args: &[&str]) -> Command {
    let mut c = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    c.args(args);
    c
}

struct Test {
    label: String,
    name: String,
    exe: String,
    dir: PathBuf,
}

fn main() -> ExitCode {
    let since = Instant::now();
    kill_groups_on_signals();
    let var = |k| std::env::var(k).ok();
    let (test_b, ci_b, before) = match (
        budget(var("TEST_BUDGET_SECONDS").as_deref(), 20),
        budget(var("CI_BUDGET_SECONDS").as_deref(), 300),
        spent_before(var("SANDCASTLE_CI_START").as_deref(), SystemTime::now()),
    ) {
        (Ok(t), Ok(c), Ok(b)) => (t, c, b),
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
            eprintln!("xtask: {e}");
            return ExitCode::from(2);
        }
    };
    if std::env::args().nth(1).as_deref() != Some("ci") {
        eprintln!("usage: xtask ci (run it through scripts/ci.sh)");
        return ExitCode::from(2);
    }
    let clock = RealClock { since, before };
    let commit = commit();
    let code = match ci(&clock, test_b, ci_b) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(e) => {
            eprintln!("xtask: {e}");
            1
        }
    };
    println!("ci: commit {commit}, exit {code}");
    ExitCode::from(code)
}

/// The commit the run checks out, `HEAD`, marked when the tree differs from it; `unknown`
/// outside a git repository.
fn commit() -> String {
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|out| out.status.success())?;
        Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    match (git(&["rev-parse", "HEAD"]), git(&["status", "--porcelain"])) {
        (Some(sha), Some(changes)) if !changes.is_empty() => {
            format!("{sha} with uncommitted changes")
        }
        (Some(sha), _) => sha,
        (None, _) => "unknown".into(),
    }
}

/// `Ok(true)` when everything passed.
fn ci(clock: &RealClock, test_b: Duration, ci_deadline: Duration) -> io::Result<bool> {
    let stopped = || {
        println!("ci: stopped at CI_BUDGET_SECONDS={}", ci_deadline.as_secs());
        Ok(false)
    };
    let stage = |cmd: &mut Command, capture| stage(cmd, capture, ci_deadline, clock);
    macro_rules! stage {
        ($cmd:expr, $cap:expr) => {
            match stage(&mut $cmd, $cap)? {
                Ok(out) => out,
                Err(true) => return stopped(),
                Err(false) => {
                    println!("ci: `{:?}` failed", $cmd);
                    return Ok(false);
                }
            }
        };
    }
    let metadata = stage!(cargo(&members::QUERY), Capture::Stdout);
    let refused = members::without_lints(&metadata).map_err(io::Error::other)?;
    if !refused.is_empty() {
        for member in refused {
            println!("ci: {member}");
        }
        return Ok(false);
    }
    stage!(cargo(&["fmt", "--all", "--check"]), Capture::None);
    stage!(
        cargo(&[
            "clippy",
            "--quiet",
            "--workspace",
            "--all-targets",
            "--locked",
            "--",
            "-D",
            "warnings"
        ]),
        Capture::None
    );
    let json = stage!(
        cargo(&[
            "test",
            "--workspace",
            "--locked",
            "--quiet",
            "--no-run",
            "--message-format=json"
        ]),
        Capture::Stdout
    );

    let mut tests = Vec::new();
    for line in json
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
    {
        let (Some(exe), true) = (
            line["executable"].as_str(),
            line["reason"] == "compiler-artifact" && line["profile"]["test"] == true,
        ) else {
            continue;
        };
        let dir = PathBuf::from(line["manifest_path"].as_str().unwrap_or("Cargo.toml"))
            .parent()
            .map(PathBuf::from)
            .unwrap_or_default();
        let short = line["target"]["name"].as_str().unwrap_or(exe);
        let listing = stage!(
            Command::new(exe)
                .args(["--list", "--format", "terse"])
                .current_dir(&dir),
            Capture::Stdout
        );
        for name in listing.lines().filter_map(|l| l.strip_suffix(": test")) {
            tests.push(Test {
                label: format!("{short}::{name}"),
                name: name.into(),
                exe: exe.into(),
                dir: dir.clone(),
            });
        }
    }

    let (mut passed, mut failed, hit_ci) = run_tests(tests, clock, test_b, ci_deadline)?;
    if hit_ci {
        return stopped();
    }
    let mut doc = cargo(&["test", "--workspace", "--locked", "--doc"]);
    match stage(&mut doc, Capture::Both)? {
        Ok(_) => passed += 1,
        Err(true) => return stopped(),
        Err(false) => failed += 1,
    }
    println!(
        "ci: {passed} passed, {failed} failed in {:.1}s",
        clock.now().as_secs_f64()
    );
    Ok(failed == 0)
}

/// One check under the run deadline: `Ok(captured output)`, or `Err(true)` when the deadline
/// stopped it and `Err(false)` when it failed.
fn stage(
    cmd: &mut Command,
    capture: Capture,
    ci_deadline: Duration,
    clock: &RealClock,
) -> io::Result<Result<String, bool>> {
    let (outcome, out) = run(cmd, capture, ci_deadline, clock)?;
    Ok(match outcome {
        Outcome::Passed => Ok(out),
        Outcome::TimedOut => Err(true),
        Outcome::Failed => {
            match capture {
                Capture::Both => print!("{out}"),
                // `cargo --message-format=json`: the diagnostics are on stdout.
                Capture::Stdout => out
                    .lines()
                    .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                    .filter_map(|m| m["message"]["rendered"].as_str().map(str::to_owned))
                    .for_each(|m| print!("{m}")),
                Capture::None => {}
            }
            Err(false)
        }
    })
}

/// Every test in its own process, on as many workers as cores. Returns (passed, failed, run deadline hit).
fn run_tests(
    tests: Vec<Test>,
    clock: &RealClock,
    test_b: Duration,
    ci_deadline: Duration,
) -> io::Result<(usize, usize, bool)> {
    let queue = Mutex::new(VecDeque::from(tests));
    let (passed, failed, hit_ci) = (
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicBool::new(false),
    );
    let worker = || -> io::Result<()> {
        loop {
            if hit_ci.load(SeqCst) || clock.now() >= ci_deadline {
                hit_ci.store(true, SeqCst);
                return Ok(());
            }
            let Some(t) = queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front()
            else {
                return Ok(());
            };
            let start = clock.now();
            let deadline = test_deadline(start, test_b, ci_deadline);
            let mut cmd = Command::new(&t.exe);
            cmd.args(["--exact", &t.name, "--test-threads=1"])
                .current_dir(&t.dir)
                .env("CARGO_MANIFEST_DIR", &t.dir)
                .stdin(Stdio::null());
            let (outcome, out) = run(&mut cmd, Capture::Both, deadline, clock)?;
            let l = &t.label;
            match outcome {
                Outcome::Passed => {
                    passed.fetch_add(1, SeqCst);
                    println!(
                        "ok   {l} ({:.1}s)",
                        clock.now().saturating_sub(start).as_secs_f64()
                    );
                    continue;
                }
                Outcome::Failed => println!("FAIL {l}\n{out}"),
                Outcome::TimedOut if deadline == ci_deadline => {
                    hit_ci.store(true, SeqCst);
                    println!(
                        "TIMEOUT {l}: reached CI_BUDGET_SECONDS={}\n{out}",
                        ci_deadline.as_secs()
                    );
                }
                Outcome::TimedOut => println!(
                    "TIMEOUT {l}: reached TEST_BUDGET_SECONDS={}\n{out}",
                    test_b.as_secs()
                ),
            }
            failed.fetch_add(1, SeqCst);
        }
    };
    let n = thread::available_parallelism().map_or(1, usize::from);
    thread::scope(|s| {
        // every worker starts before the first join (a lazy `map` would run them one by one)
        let mut handles = Vec::with_capacity(n);
        for _ in 0..n {
            handles.push(s.spawn(worker));
        }
        handles.into_iter().try_for_each(|h| {
            h.join()
                .unwrap_or_else(|_| Err(io::Error::other("worker panicked")))
        })
    })?;
    Ok((
        passed.into_inner(),
        failed.into_inner(),
        hit_ci.into_inner(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Time is controlled by the test: `sleep` only advances `now`.
    struct FakeClock(Cell<Duration>);
    impl Clock for FakeClock {
        fn now(&self) -> Duration {
            self.0.get()
        }
        fn sleep(&self, d: Duration) {
            self.0.set(self.0.get() + d);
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
        let clock = FakeClock(Cell::new(start));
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
}
