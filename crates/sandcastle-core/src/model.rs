//! The staging record kept in the Store and the result block (PRD §6.6).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const RESULT_SCHEMA: &str = "sandcastle-result/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Converging,
    Ready,
    Failed,
    Destroyed,
}

impl Status {
    pub fn is_terminal(self) -> bool {
        self != Status::Converging
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    pub requested: String,
    pub sha: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Failure {
    pub step: String,
    pub message: String,
    pub excerpt: Option<String>,
    /// Later milestone: always null.
    pub links: Option<Vec<String>>,
}

/// `sandcastle-result/v1`. Fields of later milestones are always present and null.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultBlock {
    pub schema: String,
    pub name: String,
    pub seq: u64,
    pub status: Status,
    pub basis: Option<Value>,
    pub composition: BTreeMap<String, Pin>,
    pub digest: Option<Value>,
    pub urls: BTreeMap<String, String>,
    /// Seconds per step of the run that produced this block; `migrate` (a
    /// later milestone) is present and null.
    pub phases: BTreeMap<String, Option<f64>>,
    pub builds: Option<Value>,
    pub error: Option<Failure>,
    pub approval: Option<Value>,
    pub expires_at: Option<Value>,
}

impl ResultBlock {
    pub fn converging(name: &str, seq: u64, composition: BTreeMap<String, Pin>) -> Self {
        ResultBlock {
            schema: RESULT_SCHEMA.into(),
            name: name.into(),
            seq,
            status: Status::Converging,
            basis: None,
            composition,
            digest: None,
            urls: BTreeMap::new(),
            phases: BTreeMap::from([("migrate".into(), None)]),
            builds: None,
            error: None,
            approval: None,
            expires_at: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Up,
    Down,
}

/// What the last command asked for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Desired {
    pub seq: u64,
    pub op: Op,
    /// Service → requested ref (branch or SHA); services absent here take the default branch.
    pub overrides: BTreeMap<String, String>,
}

/// `journal/<name>`: the desired state and the block describing the last run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Journal {
    pub desired: Desired,
    pub result: ResultBlock,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Handle {
    pub name: String,
    pub seq: u64,
}
