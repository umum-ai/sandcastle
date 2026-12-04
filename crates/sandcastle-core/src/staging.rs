//! What the surfaces return for a staging: the handle and the result block
//! (PRD §6.6, `sandcastle-result/v1`).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The longest a `wait` may block (PRD §6.1).
pub const MAX_WAIT_SECONDS: u64 = 15 * 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Handle {
    pub name: String,
    pub seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Converging,
    Ready,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Pinned {
    /// The ref as asked: a branch or a commit SHA.
    pub requested: String,
    /// The commit SHA it resolved to at admission.
    pub sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StagingError {
    /// The step that failed: `resolve`, `start`, `build`, `apply` or `probe`.
    pub step: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResultBlock {
    /// Always `sandcastle-result/v1`.
    pub version: String,
    pub name: String,
    pub seq: u64,
    pub status: Status,
    /// Service → requested ref and its SHA.
    pub composition: BTreeMap<String, Pinned>,
    /// Service → URL, from the stack's `sandcastle` output.
    pub urls: BTreeMap<String, String>,
    /// Phase → whole seconds it took (`resolve`, `build`, `apply`, `probe`).
    pub phases: BTreeMap<String, u64>,
    pub error: Option<StagingError>,
}

pub const RESULT_VERSION: &str = "sandcastle-result/v1";

impl Status {
    pub fn is_terminal(self) -> bool {
        self != Status::Converging
    }
}

/// The record of one staging in the Store, `journal/<name>` (PRD §7.2, the
/// part this milestone needs): what is shown, and the stack it is applied from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    pub result: ResultBlock,
    pub stack: StackPin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackPin {
    pub repo: String,
    pub path: String,
    /// The stack repository's default branch, resolved at admission.
    pub sha: String,
}

pub fn journal_key(name: &str) -> String {
    format!("journal/{name}")
}

/// PRD §6.1: lowercase `[a-z][a-z0-9-]*`, 2–29 characters.
pub fn valid_name(name: &str) -> bool {
    let b = name.as_bytes();
    (2..=29).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

#[cfg(test)]
mod tests {
    use super::valid_name;

    #[test]
    fn names_follow_prd_6_1() {
        for ok in ["ab", "api-76", "a-", &"a".repeat(29)] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["a", "1a", "-a", "Api", "a_b", "", &"a".repeat(30)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }
}
