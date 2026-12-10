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
//! Before any check, `xtask ci` requires that every member of the workspace take the workspace's
//! lints ([`members`]), and that no file the repository tracks (`git ls-files`) be over 500 lines,
//! but the two exceptions decision 14 names ([`lengths`]).
//! `xtask release …` is the release workflow's ([`xtask::release`]), no part of the gate.
//! The run's last line names the commit it ran on and its exit status; the line before it, once
//! the tests ran, their count.

mod contract;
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
        None => ci(&clock, test_b, ci_b),
        Some((select, filter)) => suite(&clock, test_b, ci_b, select, filter),
    };
    let code = match result {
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

/// Says how far the run's clock is once `stage` passed, so that a run's log shows where its time went.
fn reached(clock: &RealClock, stage: &str) {
    println!("ci: {stage} passed at {:.1}s", clock.now().as_secs_f64());
}

/// What the members query's answer `metadata` refuses: members without the workspace's lints, a
/// contract suite the tests would run.
fn refused_members(metadata: &str) -> io::Result<Vec<String>> {
    let manifests = members::manifests(metadata).map_err(io::Error::other)?;
    let mut refused = members::without_lints(&manifests).map_err(io::Error::other)?;
    refused.extend(contract::refused(metadata).map_err(io::Error::other)?);
    Ok(refused)
}

/// The run stopped at its deadline: never a pass.
fn stopped(ci_deadline: Duration) -> bool {
    println!("ci: stopped at CI_BUDGET_SECONDS={}", ci_deadline.as_secs());
    false
}

/// [`stage`] in a function returning the run's result: the captured output, or the run ends
/// there, stopped at its deadline or failed.
macro_rules! check {
    ($cmd:expr, $cap:expr, $deadline:expr, $clock:expr) => {
        match stage(&mut $cmd, $cap, $deadline, $clock)? {
            Ok(out) => out,
            Err(true) => return Ok(stopped($deadline)),
            Err(false) => {
                println!("ci: `{:?}` failed", $cmd);
                return Ok(false);
            }
        }
    };
}

/// `Ok(true)` when everything passed.
fn ci(clock: &RealClock, test_b: Duration, ci_deadline: Duration) -> io::Result<bool> {
    let metadata = check!(cargo(&members::QUERY), Capture::Stdout, ci_deadline, clock);
    let mut refused = refused_members(&metadata)?;
    let tracked = check!(
        git(&["ls-files", "-z"]),
        Capture::Stdout,
        ci_deadline,
        clock
    );
    let root = std::env::current_dir()?;
    refused.extend(lengths::over_limit(&tracked, &root).map_err(io::Error::other)?);
    if !refused.is_empty() {
        for line in refused {
            println!("ci: {line}");
        }
        return Ok(false);
    }
    // The commit hooks over every file: a fixer that changes one fails the run, and the review loop
    // commits its fix.
    check!(
        Command::new("prek").args(["run", "--all-files"]),
        Capture::Both,
        ci_deadline,
        clock
    );
    reached(clock, "the commit hooks");
    let clippy = [
        "clippy",
        "--quiet",
        "--workspace",
        "--all-targets",
        "--locked",
    ];
    // Clippy's check, quiet when it passes. On a finding it runs again to fix what it can by itself
    // (a fix checks every crate again, so only then), for the review loop to commit; that run goes
    // through every crate, where `-D warnings` stops at the first that fails, and what it prints is
    // the whole list for the next round.
    match run(
        cargo(&clippy).args(["--", "-D", "warnings"]),
        Capture::Both,
        ci_deadline,
        clock,
    )?
    .0
    {
        Outcome::Passed => reached(clock, "clippy"),
        Outcome::TimedOut => return Ok(stopped(ci_deadline)),
        Outcome::Failed => {
            let before = check!(git(&["diff"]), Capture::Stdout, ci_deadline, clock);
            let list = check!(
                cargo(&clippy).args([
                    "--message-format",
                    "short",
                    "--fix",
                    "--allow-dirty",
                    "--allow-staged"
                ]),
                Capture::Both,
                ci_deadline,
                clock
            );
            print!("{list}");
            if check!(git(&["diff"]), Capture::Stdout, ci_deadline, clock) != before {
                println!("ci: clippy fixed what it could by itself; its fixes are to be committed");
            }
            println!("ci: clippy found the warnings above");
            return Ok(false);
        }
    }
    suite(clock, test_b, ci_deadline, &[], None)
}

/// Builds the tests cargo's `select` names (all of them, the doc tests too, when it names none),
/// and runs those whose name holds `filter`. `Ok(true)` when every one passed.
fn suite(
    clock: &RealClock,
    test_b: Duration,
    ci_deadline: Duration,
    select: &[&str],
    filter: Option<&str>,
) -> io::Result<bool> {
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
        return Ok(stopped(ci_deadline));
    }
    if select.is_empty() {
        let mut doc = cargo(&["test", "--workspace", "--locked", "--doc"]);
        match stage(&mut doc, Capture::Both, ci_deadline, clock)? {
            Ok(_) => passed += 1,
            Err(true) => return Ok(stopped(ci_deadline)),
            Err(false) => failed += 1,
        }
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
mod tests;
