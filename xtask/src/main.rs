//! `cargo run -q --locked -p xtask -- ci`: the project's checks under two time budgets,
//! the same locally and on GitHub.
//!
//! - one test runs at most `TEST_BUDGET_SECONDS` (default 20); a test that reaches it is killed and fails;
//! - the whole run (compilation included) takes at most `CI_BUDGET_SECONDS` (default 300), counted from the
//!   start of the xtask; at the deadline the running check is killed and the run fails.
//!
//! Every test runs as its own process, in parallel, so each one can be killed alone.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io;
use std::path::PathBuf;
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

pub trait Clock {
    /// Time since the xtask started.
    fn now(&self) -> Duration;
    fn sleep(&self, d: Duration);
}

pub trait Proc {
    /// `Some(success)` once the process has ended.
    fn try_wait(&mut self) -> io::Result<Option<bool>>;
    fn kill(&mut self) -> io::Result<()>;
}

struct RealClock(Instant);

impl Clock for RealClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
    fn sleep(&self, d: Duration) {
        thread::sleep(d);
    }
}

impl Proc for Child {
    fn try_wait(&mut self) -> io::Result<Option<bool>> {
        Ok(Child::try_wait(self)?.map(|s| s.success()))
    }
    fn kill(&mut self) -> io::Result<()> {
        Child::kill(self)?;
        self.wait().map(drop)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    Failed,
    TimedOut,
}

/// Polls `p` every `poll` until it ends or `clock.now() >= deadline`, then kills it.
pub fn supervise(
    p: &mut dyn Proc,
    deadline: Duration,
    clock: &dyn Clock,
    poll: Duration,
) -> io::Result<Outcome> {
    loop {
        if let Some(ok) = p.try_wait()? {
            return Ok(if ok { Outcome::Passed } else { Outcome::Failed });
        }
        let now = clock.now();
        if now >= deadline {
            p.kill()?;
            return Ok(Outcome::TimedOut);
        }
        clock.sleep(poll.min(deadline - now)); // never overshoot the deadline
    }
}

/// A test stops at its own budget or at the run deadline, whichever comes first.
pub fn test_deadline(start: Duration, test_budget: Duration, ci_deadline: Duration) -> Duration {
    (start + test_budget).min(ci_deadline)
}

/// Whole seconds from an env var value, `default` when unset; zero or garbage is an error.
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

/// Runs `cmd` under `deadline`; captured output goes to a temp file, so a chatty child never blocks.
fn run(
    cmd: &mut Command,
    capture: Capture,
    deadline: Duration,
    clock: &dyn Clock,
) -> io::Result<(Outcome, String)> {
    static N: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "xtask-{}-{}",
        std::process::id(),
        N.fetch_add(1, SeqCst)
    ));
    if capture != Capture::None {
        let out = File::create(&path)?;
        if capture == Capture::Both {
            cmd.stderr(out.try_clone()?);
        }
        cmd.stdout(out);
    }
    let mut child = cmd.spawn()?;
    let outcome = supervise(&mut child, deadline, clock, Duration::from_millis(20))?;
    let out = fs::read(&path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let _ = fs::remove_file(&path);
    Ok((outcome, out))
}

fn cargo(args: &[&str]) -> Command {
    let mut c = Command::new(std::env::var_os("CARGO").unwrap_or("cargo".into()));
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
    let clock = RealClock(Instant::now());
    let var = |k| std::env::var(k).ok();
    let (test_b, ci_b) = match (
        budget(var("TEST_BUDGET_SECONDS").as_deref(), 20),
        budget(var("CI_BUDGET_SECONDS").as_deref(), 300),
    ) {
        (Ok(t), Ok(c)) => (t, c),
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("xtask: {e}");
            return ExitCode::from(2);
        }
    };
    if std::env::args().nth(1).as_deref() != Some("ci") {
        eprintln!("usage: cargo run -p xtask -- ci");
        return ExitCode::from(2);
    }
    match ci(&clock, test_b, ci_b) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `Ok(true)` when everything passed.
fn ci(clock: &RealClock, test_b: Duration, ci_deadline: Duration) -> io::Result<bool> {
    let stopped = || {
        println!("ci: stopped at CI_BUDGET_SECONDS={}", ci_deadline.as_secs());
        Ok(false)
    };
    // One check under the run deadline: `Ok(captured output)`, or `Err(true)`
    // when the deadline stopped it and `Err(false)` when it failed.
    let stage = |cmd: &mut Command, capture| -> io::Result<Result<String, bool>> {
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
    };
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
                    println!("ok   {l} ({:.1}s)", (clock.now() - start).as_secs_f64());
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
        let handles: Vec<_> = (0..n).map(|_| s.spawn(worker)).collect();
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
            Some((start + budget - POLL, true)),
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
