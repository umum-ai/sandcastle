//! The gate's checks in their order. A run goes through every one, whatever an earlier one found, and
//! at its end names those that refused the tree and those it could not judge.
//!
//! What writes into the tree runs after the tests, which read it: the commit hooks, whose fixers
//! change files, and clippy's own fixes. The review loop commits what either wrote.

use std::io;
use std::process::Command;
use std::time::Duration;

use crate::supervise::{Capture, Outcome, RealClock, run};
use crate::{Verdict, cargo, contract, git, lengths, members, reached, stage, suite};

const CLIPPY: [&str; 5] = [
    "clippy",
    "--quiet",
    "--workspace",
    "--all-targets",
    "--locked",
];

/// Every check of the gate, under the run's deadline.
pub fn ci(clock: &RealClock, test_b: Duration, deadline: Duration) -> Verdict {
    let mut contained = false;
    let mut findings = String::new();
    let mut verdicts = vec![
        (
            "the members",
            members_verdict(clock, deadline, &mut contained),
        ),
        ("the file lengths", lengths_verdict(clock, deadline)),
        ("clippy", clippy(clock, deadline, &mut findings)),
    ];
    verdicts.push((
        "the tests",
        if contained {
            suite(clock, test_b, deadline, &[], None)
        } else {
            println!("ci: no test is run: one might reach Google or a stand");
            Ok(Verdict::LeftOut)
        },
    ));
    verdicts.push(("the commit hooks", hooks(clock, deadline)));
    if matches!(verdicts[2].1, Ok(Verdict::Refused)) {
        verdicts.push(("clippy's fixes", clippy_fixes(clock, deadline, &findings)));
    }
    told(verdicts)
}

/// Names the checks that refused the tree and those that did not judge it; the run's own verdict.
fn told(verdicts: Vec<(&str, io::Result<Verdict>)>) -> Verdict {
    let (mut refused, mut left_out, mut whole) = (Vec::new(), Vec::new(), Verdict::Passed);
    for (check, verdict) in verdicts {
        let verdict = verdict.unwrap_or_else(|e| {
            println!("ci: {check}: {e}");
            Verdict::LeftOut
        });
        match verdict {
            Verdict::Passed => continue,
            Verdict::Refused => refused.push(check),
            Verdict::LeftOut | Verdict::Stopped => left_out.push(check),
        }
        if whole != Verdict::Stopped {
            whole = verdict;
        }
    }
    for (how, checks) in [("refused by", refused), ("not judged in full", left_out)] {
        if !checks.is_empty() {
            println!("ci: {how}: {}", checks.join(", "));
        }
    }
    whole
}

/// Whether every member takes the workspace's lints, and no test of the workspace is one of a suite
/// that reaches outside the process: only then is `contained` set.
fn members_verdict(
    clock: &RealClock,
    deadline: Duration,
    contained: &mut bool,
) -> io::Result<Verdict> {
    let metadata = match stage(
        &mut cargo(&members::QUERY),
        Capture::Stdout,
        deadline,
        clock,
    )? {
        Ok(metadata) => metadata,
        Err(verdict) => return Ok(verdict),
    };
    let reach = contract::refused(&metadata).map_err(io::Error::other)?;
    *contained = reach.is_empty();
    let manifests = members::manifests(&metadata).map_err(io::Error::other)?;
    let mut lines = members::without_lints(&manifests).map_err(io::Error::other)?;
    lines.extend(reach);
    Ok(refused(&lines))
}

/// Whether every tracked file holds to the limit of its length.
fn lengths_verdict(clock: &RealClock, deadline: Duration) -> io::Result<Verdict> {
    let tracked = match stage(
        &mut git(&["ls-files", "-z"]),
        Capture::Stdout,
        deadline,
        clock,
    )? {
        Ok(tracked) => tracked,
        Err(verdict) => return Ok(verdict),
    };
    let root = std::env::current_dir()?;
    Ok(refused(
        &lengths::over_limit(&tracked, &root).map_err(io::Error::other)?,
    ))
}

/// Prints the findings `lines`, which refuse the tree when there is one.
fn refused(lines: &[String]) -> Verdict {
    for line in lines {
        println!("ci: {line}");
    }
    if lines.is_empty() {
        Verdict::Passed
    } else {
        Verdict::Refused
    }
}

/// The commit hooks over every file: a fixer that changes one refuses the tree.
fn hooks(clock: &RealClock, deadline: Duration) -> io::Result<Verdict> {
    let mut prek = Command::new("prek");
    prek.args(["run", "--all-files"]);
    Ok(match stage(&mut prek, Capture::Both, deadline, clock)? {
        Ok(_) => {
            reached(clock, "the commit hooks");
            Verdict::Passed
        }
        Err(Verdict::LeftOut) => Verdict::Refused,
        Err(verdict) => verdict,
    })
}

/// Clippy's check, which writes nothing: quiet, what it found left in `findings` for
/// [`clippy_fixes`] to print a whole list in its place.
fn clippy(clock: &RealClock, deadline: Duration, findings: &mut String) -> io::Result<Verdict> {
    let mut check = cargo(&CLIPPY);
    check.args(["--", "-D", "warnings"]);
    let (outcome, said) = run(&mut check, Capture::Both, deadline, clock)?;
    *findings = said;
    Ok(match outcome {
        Outcome::Passed => {
            reached(clock, "clippy");
            Verdict::Passed
        }
        Outcome::Failed => Verdict::Refused,
        Outcome::TimedOut => Verdict::Stopped,
    })
}

/// Clippy again after its check refused, to fix what it can by itself (a fix checks every crate
/// again, so only then). This run goes through every crate, where `-D warnings` stops at the first
/// that fails, and what it prints is the whole list for the next round; when it has none to give,
/// the check's `findings` are told instead.
fn clippy_fixes(clock: &RealClock, deadline: Duration, findings: &str) -> io::Result<Verdict> {
    let diff = || stage(&mut git(&["diff"]), Capture::Stdout, deadline, clock);
    let before = diff()?;
    let mut fix = cargo(&CLIPPY);
    fix.args([
        "--message-format",
        "short",
        "--fix",
        "--allow-dirty",
        "--allow-staged",
    ]);
    let (outcome, list) = run(&mut fix, Capture::Both, deadline, clock)?;
    let whole = outcome != Outcome::TimedOut && !list.is_empty();
    print!("{}", if whole { &list } else { findings });
    if matches!((before, diff()?), (Ok(before), Ok(after)) if before != after) {
        println!("ci: clippy fixed what it could by itself; its fixes are to be committed");
    }
    println!("ci: clippy found the warnings above");
    Ok(match outcome {
        Outcome::Passed => Verdict::Passed,
        Outcome::Failed => Verdict::LeftOut,
        Outcome::TimedOut => Verdict::Stopped,
    })
}
