//! The documents an adopter reads (PRD §15: the README, `docs/guide/`, the skills), held to what the
//! code takes: their links, the commands by comment, the configs, the reference's keys and the order
//! of a human's steps. The commands for a shell are the binary's tests' (`src/main.rs`).

mod install;
mod links;
mod reference;
mod text;

use std::path::Path;

use sandcastle::cli::{Context, run};
use sandcastle_core::config::{Config, Settings};
use tempfile::TempDir;
use text::{documents, filled, parts};

use crate::common::roots_world::{Branch, PLATFORM, RootsWorld};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

fn read(path: &str) -> String {
    std::fs::read_to_string(Path::new(ROOT).join(path)).unwrap()
}

/// The blocks of `text` fenced as `language`.
fn blocks(text: &str, language: &str) -> Vec<String> {
    let of = |(fence, body): (Option<String>, String)| (fence? == language).then_some(body);
    parts(text).into_iter().filter_map(of).collect()
}

/// The archive as a release packs it, unpacked: the directory that holds it, and its own.
fn archive() -> (TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let packed = dir.path().join(xtask::archive::NAME);
    xtask::archive::pack(Path::new(ROOT), "1.2.3", &packed).unwrap();
    let unzipped = flate2::read::GzDecoder::new(std::fs::File::open(packed).unwrap());
    tar::Archive::new(unzipped).unpack(dir.path()).unwrap();
    let unpacked = dir.path().join("sandcastle-1.2.3");
    (dir, unpacked)
}

/// The archive's example config, on its example stack, has no problem.
#[tokio::test]
async fn the_archives_example_validates() {
    let (_dir, at) = archive();
    let (config, stack) = (
        at.join("docs/guide/sandcastle.yaml"),
        at.join("demo/repos/demo/infra-gcp/main"),
    );
    let checkout = format!("acme/infra={}", stack.display());
    let args = ["validate", "--config", config.to_str().unwrap()];
    let code = run(
        args.into_iter().chain(["--checkout", &checkout]),
        Context::process(),
    );
    assert_eq!(code.await, 0);
}

/// Every whole config and settings file the documents show is taken without a problem.
#[test]
fn every_whole_file_shown_is_taken() {
    let mut seen = (0, 0);
    for (path, text) in documents() {
        for yaml in blocks(&text, "yaml") {
            if yaml.lines().any(|l| l.starts_with("cloud:")) {
                Settings::from_yaml(&yaml).unwrap_or_else(|e| panic!("{path}: {e}\n{yaml}"));
                seen.0 += 1;
            } else if yaml.lines().any(|l| l == "version: 1") {
                Config::from_yaml(&yaml).unwrap_or_else(|e| panic!("{path}: {e}\n{yaml}"));
                seen.1 += 1;
            }
        }
    }
    assert!(seen.0 > 0 && seen.1 > 0, "{seen:?}");
}

/// Every command given for a comment (a block fenced `comment`) is one the handler of comments
/// takes: its reply is no usage and no refusal of a word.
#[tokio::test]
async fn every_command_by_comment_is_taken() {
    let branch = Branch {
        name: "network",
        base: "main",
        files: &[("roots/network/main.tf", "# changed\n")],
    };
    let mut w = RootsWorld::new(&[branch]).await;
    let n = w.open("network").await;
    let mut taken = 0;
    for (path, text) in documents() {
        for line in blocks(&text, "comment").iter().flat_map(|b| b.lines()) {
            // the demo's agent is of `allow`, its third account an approver
            let staging = ["create", "destroy", "status", "list"];
            let verb = line.split_whitespace().nth(1).unwrap_or_default();
            let user = if staging.contains(&verb) { 0 } else { 2 };
            let reply = w.comment(user, PLATFORM, n, &filled(line)).await;
            let answer = reply.split_once("\n\n").unwrap().1;
            for wrong in [
                "command",
                "takes",
                "is not a staging name",
                "is not `svc=ref`",
                "gives no valid staging name",
                "no service of the config",
            ] {
                assert!(!answer.contains(wrong), "{path}: {line}\n{reply}");
            }
            taken += 1;
        }
    }
    assert!(taken > 0);
}

/// A human's steps are the same, in the same order, in the install guide and in the adoption skill,
/// and in the order of PRD §15.
#[test]
fn a_humans_steps_have_one_order() {
    let guide = read("docs/guide/install.md");
    let numbered = |line: &str| {
        let (number, title) = line.split_once(". ")?;
        number.parse::<u32>().ok().map(|_| title.to_owned())
    };
    let steps: Vec<String> = (guide.lines())
        .filter_map(|line| numbered(line.strip_prefix("## ")?))
        .collect();
    let skill = read("skills/adopt-sandcastle/SKILL.md");
    let asked = skill.split("\n## 3. ").nth(1).unwrap();
    let titles: Vec<String> = (asked.lines())
        .filter_map(numbered)
        .map(|step| step.split("**").nth(1).unwrap().to_owned())
        .collect();
    assert_eq!(steps, titles);
    let prd = read("docs/PRD.md");
    let human = prd.split("what only a human can do").nth(1).unwrap();
    let words = human.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut rest = words.as_str();
    for (step, said) in steps.iter().zip([
        "cloud account and billing",
        "creating and installing the App",
        "choosing approvers",
        "applying the bootstrap",
        "approving the first config",
        "the first IaC",
    ]) {
        let found = rest.split_once(said);
        rest = found
            .unwrap_or_else(|| panic!("{step}: {said} in {rest}"))
            .1;
    }
    assert_eq!(steps.len(), 6);
}
