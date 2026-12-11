//! Check the public handbook, README and skills against the implementation. The binary's
//! own tests also parse the shell commands with the full CLI parser.

mod install;
mod links;
mod reference;
mod text;

use std::path::Path;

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

/// The result example is a complete wire value, including optional fields
/// that would silently disappear if a reader copied a misspelled key.
#[test]
fn the_example_result_round_trips() {
    let mut seen = false;
    for (path, text) in documents() {
        for yaml in blocks(&text, "yaml") {
            if yaml.starts_with("version: sandcastle-result/v1") {
                let block: sandcastle_core::staging::ResultBlock =
                    serde_yaml::from_str(&yaml).unwrap_or_else(|e| panic!("{path}: {e}"));
                let expected: serde_yaml::Value = serde_yaml::from_str(&yaml).unwrap();
                assert_eq!(serde_yaml::to_value(block).unwrap(), expected, "{path}");
                seen = true;
            }
        }
    }
    assert!(seen, "missing staging result example");
}
