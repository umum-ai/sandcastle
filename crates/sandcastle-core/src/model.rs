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

/// What the last admitted command asked for, its refs pinned (PRD §7.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Desired {
    pub seq: u64,
    pub op: Op,
    /// Service → requested ref and the commit SHA it resolved to at admission.
    pub composition: BTreeMap<String, Pin>,
    /// The infra stack repository's commit SHA, pinned at admission.
    pub stack: Option<String>,
    /// The request id of the command's receipt; null in a journal written
    /// before receipts existed (milestone 1).
    pub receipt: Option<String>,
    /// Later milestone: always null.
    pub digests: Option<Value>,
}

/// What executions observed: the result block of `seq` and the step running now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Observed {
    #[serde(flatten)]
    pub result: ResultBlock,
    pub step: Option<String>,
    /// Later milestone: always null.
    pub starts: Option<Value>,
}

/// The execution holding a staging.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lease {
    pub execution: String,
}

/// `journal/<name>`: the whole in-flight state of one staging (PRD §7.2).
/// Fields of later milestones are present and null. Reads also take the
/// milestone 1 shape `{desired: {seq, op, overrides}, result}` (PRD §10: the
/// schema grows compatibly); the next write stores the current shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Journal {
    pub desired: Desired,
    pub observed: Observed,
    pub lease: Option<Lease>,
    /// Seq → the seq that replaced it before it reached its terminal status.
    pub superseded: BTreeMap<u64, u64>,
    pub applies: Option<Value>,
    pub bundles: Option<Value>,
    pub watermark: Option<Value>,
    pub expires_at: Option<Value>,
    pub release: Option<Value>,
}

impl Serialize for Journal {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Journal::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for Journal {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let value = Value::deserialize(deserializer)?;
        if value.get("observed").is_some() {
            return Journal::deserialize(value).map_err(D::Error::custom);
        }
        #[derive(Deserialize)]
        struct OldDesired {
            seq: u64,
            op: Op,
        }
        #[derive(Deserialize)]
        struct Old {
            desired: OldDesired,
            result: ResultBlock,
        }
        let old = Old::deserialize(value).map_err(D::Error::custom)?;
        Ok(Journal {
            desired: Desired {
                seq: old.desired.seq,
                op: old.desired.op,
                composition: old.result.composition.clone(),
                stack: None,
                receipt: None,
                digests: None,
            },
            observed: Observed {
                result: old.result,
                step: None,
                starts: None,
            },
            lease: None,
            superseded: BTreeMap::new(),
            applies: None,
            bundles: None,
            watermark: None,
            expires_at: None,
            release: None,
        })
    }
}

impl Journal {
    /// True while the desired seq has no terminal observed status.
    pub fn needs_work(&self) -> bool {
        let block = &self.observed.result;
        !(block.seq == self.desired.seq && block.status.is_terminal())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Handle {
    pub name: String,
    pub seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptState {
    Received,
    Admitted,
    Rejected,
    Superseded,
    Done,
}

/// `receipts/<request-id>`: one per command, written first (PRD §7.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub actor: String,
    /// `mcp` (later: `api`, `cli`, `comment`).
    pub surface: String,
    /// Later milestone: always null.
    pub basis: Option<Value>,
    pub op: Op,
    pub name: String,
    /// Service → ref as the command asked for it.
    pub requested: BTreeMap<String, String>,
    pub issued_at: String,
    pub state: ReceiptState,
    /// Once admitted (or settled).
    pub handle: Option<Handle>,
    /// Once rejected.
    pub refusal: Option<String>,
    /// Once superseded: the seq that replaced the handle's.
    pub superseded_by: Option<u64>,
    /// Later milestone (the mirrored reply comment): always null.
    pub reply: Option<Value>,
}

/// What `get` and `wait` answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub result: ResultBlock,
    pub step: Option<String>,
    pub superseded_by: Option<u64>,
}
