//! The end-to-end tests of the assembled product on its stands
//! ([docs/e2e.md](../../../../docs/e2e.md)).
//!
//! An example, not a test: the gate builds and lints it and never runs it
//! (the xtask refuses a gate whose tests would). `mise run e2e -- [name…]`
//! runs it (`scripts/stack-e2e.sh`), with the variables the stands' start
//! wrote in its environment; every test when none is named, one at a time,
//! in the order below. Each prints what it does and its end; the exit is 1
//! when one failed and 2 for a name that is none. `--list [name…]` prints the
//! names chosen and runs nothing.

mod change;
mod comment;
mod failures;
mod github;
mod killed;
mod release;
mod restore;
mod roots;
mod shell;
mod staging;
mod stand;
mod two_services;

use std::{process::ExitCode, time::Instant};

/// The tests, in the order a whole run takes them.
const TESTS: [&str; 9] = [
    "local_mcp_two_services",
    "local_comment_cli_rest",
    "local_failures_told",
    "local_stack_change_approved",
    "local_roots_interrupted_apply",
    "gcp_mcp_two_services",
    "gcp_killed_apply_recovers",
    "gcp_roots_to_merge",
    "gcp_release_installs",
];

#[tokio::main]
async fn main() -> ExitCode {
    let mut named: Vec<String> = std::env::args().skip(1).collect();
    let list = named.first().is_some_and(|n| n == "--list");
    if list {
        named.remove(0);
    }
    if let Some(unknown) = named.iter().find(|n| !TESTS.contains(&n.as_str())) {
        println!("e2e: no test {unknown}: the tests are {}", TESTS.join(", "));
        return ExitCode::from(2);
    }
    let chosen = |test: &&str| named.is_empty() || named.iter().any(|n| n == test);
    let chosen: Vec<&str> = TESTS.into_iter().filter(chosen).collect();
    if list {
        println!("{}", chosen.join("\n"));
        return ExitCode::SUCCESS;
    }
    let mut failed = Vec::new();
    for test in chosen {
        println!("e2e: {test}");
        let begun = Instant::now();
        let end = run(test).await;
        let took = begun.elapsed().as_secs();
        match end {
            Ok(()) => println!("ok   {test} ({took}s)"),
            Err(e) => {
                println!("FAIL {test} ({took}s): {e:#}");
                failed.push(test);
            }
        }
    }
    if failed.is_empty() {
        return ExitCode::SUCCESS;
    }
    println!("e2e: failed: {}", failed.join(", "));
    ExitCode::FAILURE
}

async fn run(test: &str) -> anyhow::Result<()> {
    match test {
        "local_mcp_two_services" => two_services::local().await,
        "local_comment_cli_rest" => comment::local().await,
        "local_failures_told" => failures::local().await,
        "local_stack_change_approved" => change::local().await,
        "local_roots_interrupted_apply" => roots::interrupted().await,
        "gcp_mcp_two_services" => two_services::gcp().await,
        "gcp_killed_apply_recovers" => killed::gcp().await,
        "gcp_roots_to_merge" => roots::merged_on_gcp().await,
        "gcp_release_installs" => release::gcp().await,
        _ => anyhow::bail!("no test {test}"),
    }
}

/// Prints a step of the running test.
pub fn step(text: &str) {
    println!("  - {text}");
}

/// The end of a test whose cleanup ran whatever it gave: its own failure
/// first, the cleanup's beside it.
fn both(ran: anyhow::Result<()>, cleaned: anyhow::Result<()>) -> anyhow::Result<()> {
    match (ran, cleaned) {
        (Err(ran), Err(cleaned)) => {
            step(&format!("the cleanup failed too: {cleaned:#}"));
            Err(ran)
        }
        (Ok(()), Err(cleaned)) => Err(cleaned.context("the cleanup")),
        (ran, Ok(())) => ran,
    }
}
