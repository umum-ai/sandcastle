//! `scripts/ci.sh` (the `ci` of t3.json and of the GitHub workflow) builds the xtask under a watchdog
//! with the run budget, then runs `xtask ci`: the project's checks under two time budgets. The
//! defaults are the local machine's; GitHub's workflow gives a whole run 900 seconds (decision 28),
//! and one test has the same limit in both places. The test tasks of `mise.toml` run through the same
//! script and budgets:
//! `xtask test unit <filter>` and `xtask test acceptance <filter>`, cargo's selection of the task
//! with the filter a substring of a test's name, as `cargo test` takes it. A whole suite runs only
//! in the gate: a test task without a filter is refused (decisions 19 and 27).
//!
//! - one test runs at most `TEST_BUDGET_SECONDS` (default 20); a test that reaches it is killed and fails;
//! - the whole run (compilation included) takes at most `CI_BUDGET_SECONDS` (default 300), counted from
//!   `SANDCASTLE_CI_START`, the second `scripts/ci.sh` started, so the build of the xtask itself counts;
//!   at the deadline the running check is killed with its process group and the run fails.
//!
//! Every check and every test runs as its own process group, tests in parallel, so each one can be
//! killed alone, with whatever it started (a `cargo` with its `rustc`s).
//!
//! `xtask ci` ([`gate`]) requires that every member of the workspace take the workspace's lints
//! ([`members`]) and that no file the repository tracks (`git ls-files`) be over 500 lines, but the
//! two exceptions decision 14 names ([`lengths`]), then runs clippy, the tests and the commit hooks.
//! One run tells what each of them finds.
//! `xtask release …` is the release workflow's ([`xtask::release`]), no part of the gate.
//! The run's last line names the commit it ran on and its exit status.

mod contract;
mod gate;
mod lengths;
mod members;
mod supervise;

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::supervise::{
    Capture, Clock, Outcome, RealClock, kill_groups_on_signals, run, test_deadline,
};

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

fn git(args: &[&str]) -> Command {
    let mut c = Command::new("git");
    c.args(args);
    c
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
    let args: Vec<String> = std::env::args().skip(1).collect();
    // the release workflow's own calls, no checks of the gate
    if let Some(("release", rest)) = args.split_first().map(|(a, rest)| (a.as_str(), rest)) {
        return xtask::release::tools::main(rest);
    }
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
    let selection: Option<(&[&str], Option<&str>)> = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()[..]
    {
        ["ci"] => None,
        ["test", "unit", filter] if !filter.is_empty() => {
            Some((&["--lib", "--bins"], Some(filter)))
        }
        ["test", "acceptance", filter] if !filter.is_empty() => {
            Some((&["--test", "it"], Some(filter)))
        }
        ["test", kind @ ("unit" | "acceptance")] | ["test", kind @ ("unit" | "acceptance"), _] => {
            eprintln!(
                "xtask: test:{kind} needs a filter: the whole suite runs in the gate, ./scripts/ci.sh"
            );
            return ExitCode::from(2);
        }
        _ => {
            eprintln!(
                "usage: xtask ci | xtask test unit <filter> | xtask test acceptance <filter> (run it through scripts/ci.sh)"
            );
            return ExitCode::from(2);
        }
    };
    let clock = RealClock { since, before };
    let commit = commit();
    let result = match selection {
        None => Ok(gate::ci(&clock, test_b, ci_b)),
        Some((select, filter)) => suite(&clock, test_b, ci_b, select, filter),
    };
    let code = match result {
        Ok(Verdict::Passed) => 0,
        Ok(Verdict::Refused | Verdict::LeftOut) => 1,
        Ok(Verdict::Stopped) => {
            println!("ci: stopped at CI_BUDGET_SECONDS={}", ci_b.as_secs());
            1
        }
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

/// Says how far the run's clock is once `stage` passed, so that a run's log shows where its time went.
fn reached(clock: &dyn Clock, stage: &str) {
    println!("ci: {stage} passed at {:.1}s", clock.now().as_secs_f64());
}

/// What a check says of the tree; only [`Verdict::Passed`] passes a run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Passed,
    Refused,
    /// The check could not judge the tree, or must not.
    LeftOut,
    /// The run's deadline came first.
    Stopped,
}

/// [`stage`] in a function returning a verdict: the captured output, or the function ends there,
/// stopped at the run's deadline or without what it needs to judge.
macro_rules! check {
    ($cmd:expr, $cap:expr, $deadline:expr, $clock:expr) => {
        match stage(&mut $cmd, $cap, $deadline, $clock)? {
            Ok(out) => out,
            Err(verdict) => {
                if verdict == Verdict::LeftOut {
                    println!("ci: `{:?}` failed", $cmd);
                }
                return Ok(verdict);
            }
        }
    };
}

/// Builds the tests cargo's `select` names (all of them, the doc tests too, when it names none),
/// and runs those whose name holds `filter`. When they do not build they are left out: none is run.
fn suite(
    clock: &dyn Clock,
    test_b: Duration,
    ci_deadline: Duration,
    select: &[&str],
    filter: Option<&str>,
) -> io::Result<Verdict> {
    let json = check!(
        cargo(&[
            "test",
            "--workspace",
            "--locked",
            "--quiet",
            "--no-run",
            "--message-format=json"
        ])
        .args(select),
        Capture::Stdout,
        ci_deadline,
        clock
    );
    if select.is_empty() {
        reached(clock, "the tests' build");
    }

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
        let listing = check!(
            Command::new(exe)
                .args(["--list", "--format", "terse"])
                .args(filter)
                .current_dir(&dir),
            Capture::Stdout,
            ci_deadline,
            clock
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
        return Ok(Verdict::Stopped);
    }
    if select.is_empty() {
        let mut doc = cargo(&["test", "--workspace", "--locked", "--doc"]);
        match stage(&mut doc, Capture::Both, ci_deadline, clock)? {
            Ok(_) => passed += 1,
            Err(Verdict::Stopped) => return Ok(Verdict::Stopped),
            Err(_) => failed += 1,
        }
    }
    println!(
        "ci: {passed} passed, {failed} failed in {:.1}s",
        clock.now().as_secs_f64()
    );
    Ok(if failed == 0 {
        Verdict::Passed
    } else {
        Verdict::Refused
    })
}

/// One check under the run deadline: `Ok(captured output)`, or `Err`, [`Verdict::Stopped`] when the
/// deadline stopped it and [`Verdict::LeftOut`] when it failed.
fn stage(
    cmd: &mut Command,
    capture: Capture,
    ci_deadline: Duration,
    clock: &dyn Clock,
) -> io::Result<Result<String, Verdict>> {
    let (outcome, out) = run(cmd, capture, ci_deadline, clock)?;
    Ok(match outcome {
        Outcome::Passed => Ok(out),
        Outcome::TimedOut => Err(Verdict::Stopped),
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
            Err(Verdict::LeftOut)
        }
    })
}

/// Every test in its own process, on as many workers as cores. Returns (passed, failed, run deadline hit).
fn run_tests(
    tests: Vec<Test>,
    clock: &dyn Clock,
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
mod tests;
