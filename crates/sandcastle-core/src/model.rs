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
    /// A run that cannot go on without a person, whose cause a new command
    /// can address (milestone 10, part 2): terminal, never retried by itself.
    NeedsAttention,
    Destroyed,
}

impl Status {
    pub fn is_terminal(self) -> bool {
        self != Status::Converging
    }

    /// A terminal status that carries an `error`: `failed` or `needs_attention`.
    pub fn is_failure(self) -> bool {
        matches!(self, Status::Failed | Status::NeedsAttention)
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
    /// The full logs of the failing tool on `serve` (milestone 9). The
    /// journal keeps them as paths (`/v1/logs/<name>/<seq>/<log>`); an
    /// answer renders them absolute for the address the caller used. Null
    /// where no tool output was kept.
    pub links: Option<Vec<String>>,
}

impl Failure {
    /// The failure, its message without local paths ([`without_paths`]).
    pub fn without_paths(self) -> Failure {
        Failure {
            message: without_paths(&self.message),
            ..self
        }
    }
}

/// What a failure message shows of a local path.
const LOCAL_PATH: &str = "<local path>";

/// `message` without the absolute paths it names (a path of the instance's
/// data or work directory is of no use to a caller: a failure's links lead
/// to its logs). A path is a word starting with `/` with at least two
/// components, at the start or after a space, `(`, `[`, `,`, `=` or a
/// quote, up to a space, a quote, `)`, `]`, `,`, `;` or `:` (so a URL is
/// kept); it is shown as `<local path>`. Milestone 9's build message ended
/// `; log <its build log>`: that is dropped whole.
pub fn without_paths(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    let mut before: Option<char> = None;
    while let Some(c) = rest.chars().next() {
        let opens = before.is_none_or(|b| b.is_whitespace() || "([,=\"'".contains(b));
        if c == '/' && opens {
            let end = rest
                .find(|c: char| c.is_whitespace() || "\"')],;:".contains(c))
                .unwrap_or(rest.len());
            let word = &rest[..end];
            if word.len() > 1 && !word.starts_with("//") && word[1..].contains('/') {
                out.push_str(LOCAL_PATH);
                rest = &rest[end..];
                before = Some('>');
                continue;
            }
        }
        out.push(c);
        before = Some(c);
        rest = &rest[c.len_utf8()..];
    }
    out.replace(&format!("; log {LOCAL_PATH}"), "")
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
    /// Service → its image this seq: `{digest, status: built|reused, log}`
    /// (`log`: the build log when built); null until the build step ends.
    pub builds: Option<Value>,
    pub error: Option<Failure>,
    pub approval: Option<Value>,
    /// When the staging expires (ISO 8601 UTC, milliseconds); null once
    /// destroyed, and in blocks written before milestone 6.
    pub expires_at: Option<String>,
    /// The IaC binary and version the run that produced this block applied
    /// or destroyed with (milestone 7); null where no IaC ran, absent in
    /// blocks written before.
    #[serde(default)]
    pub iac: Option<crate::bundle::Iac>,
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
            iac: None,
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
    /// Executions spawned for `seq` (each counted by the execution itself
    /// when it takes the lease); a new command starts a fresh count. Null in
    /// a journal of milestones 1–2 reads as 0.
    #[serde(default, deserialize_with = "null_default")]
    pub starts: u64,
}

/// `null` (or absent, with `#[serde(default)]`) reads as the default.
fn null_default<'de, D: serde::Deserializer<'de>, T: Default + Deserialize<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    Option::<T>::deserialize(deserializer).map(Option::unwrap_or_default)
}

/// The execution holding a staging, reserved in the journal before its
/// process is spawned (PRD §7.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lease {
    pub execution: String,
    /// When the start was reserved, in milliseconds since the Unix epoch;
    /// null only in a lease of milestone 2 (no link to its process).
    #[serde(default)]
    pub reserved_ms: Option<u64>,
    /// The seq whose start the execution counted when it took the lease;
    /// null while it is reserved and not yet taken.
    #[serde(default)]
    pub counted: Option<u64>,
}

impl Lease {
    /// A start reserved for `execution` now, not yet taken.
    pub fn reserved(execution: &str, now_ms: u64) -> Lease {
        Lease {
            execution: execution.into(),
            reserved_ms: Some(now_ms),
            counted: None,
        }
    }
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
    /// Seq → the request id of the receipt that entered the journal at it:
    /// what a resumed receipt is settled by, also once a later command won.
    /// Absent in journals of milestones 1–2 (only `desired.receipt` is known).
    #[serde(default)]
    pub receipts: BTreeMap<u64, String>,
    /// Milestone 7: always null.
    pub applies: Option<Value>,
    /// The bundles destroy and re-apply use (PRD §9.4); null before the
    /// first apply of milestone 5, and once destroyed.
    pub bundles: Option<Bundles>,
    pub watermark: Option<Value>,
    /// The admission time of the last admitted create plus the TTL configured
    /// then (ISO 8601 UTC, milliseconds); null once destroyed. A journal
    /// written before milestone 6 gets it on its first read
    /// ([`crate::ops::load_stamped`]).
    pub expires_at: Option<String>,
    pub release: Option<Value>,
    /// The migration jobs (`sandcastle.migrate`) of the stack last applied,
    /// in order, recorded before they run: what a later execution waits for
    /// when it finds one still running (milestone 9; empty before).
    #[serde(default)]
    pub jobs: Vec<String>,
    /// The last seq of the life the latest destroy ended, recorded by the
    /// write of `destroyed`: every seq up to it has no events or logs,
    /// whatever is still stored (milestone 9; absent before).
    #[serde(default)]
    pub destroyed_seq: Option<u64>,
    /// The seq whose terminal result this build recorded, in the same write:
    /// its events are owed also when its log is empty, while a result an
    /// earlier milestone recorded keeps an empty log (milestone 9; absent
    /// before).
    #[serde(default)]
    pub settles: Option<u64>,
    /// Expiry receipts refused because the staging needed attention: request
    /// id → refusal. That state does not last (a person's destroy leaves it
    /// and keeps the expiry), so the refusal is decided here, in the write
    /// an admission of the same receipt would race (milestone 10, part 2).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub refused: BTreeMap<String, String>,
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
                starts: 0,
            },
            lease: None,
            superseded: BTreeMap::new(),
            receipts: BTreeMap::new(),
            applies: None,
            bundles: None,
            watermark: None,
            expires_at: None,
            release: None,
            jobs: Vec::new(),
            destroyed_seq: None,
            settles: None,
            refused: BTreeMap::new(),
        })
    }
}

impl Journal {
    /// True while the desired seq has no terminal observed status.
    pub fn needs_work(&self) -> bool {
        let block = &self.observed.result;
        !(block.seq == self.desired.seq && block.status.is_terminal())
    }

    /// The last seq of a life a destroy ended (0: none): seqs up to it have
    /// no logs. A staging destroyed before milestone 9 recorded none; its
    /// `destroyed` result names it.
    pub fn life_ended(&self) -> u64 {
        let block = &self.observed.result;
        let destroyed = (block.status == Status::Destroyed).then_some(block.seq);
        self.destroyed_seq.max(destroyed).unwrap_or(0)
    }

    /// The seq at which the receipt `id` entered this journal, if it did.
    pub fn seq_of(&self, id: &str) -> Option<u64> {
        if self.desired.receipt.as_deref() == Some(id) {
            return Some(self.desired.seq);
        }
        self.receipts
            .iter()
            .find(|(_, receipt)| *receipt == id)
            .map(|(seq, _)| *seq)
    }
}

/// The digests of a staging's bundles (`bundles/<name>/<digest>` in the Store).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Bundles {
    /// The bundle of the last apply that succeeded.
    pub last_good: Option<String>,
    /// The bundle written for an apply that has not succeeded (yet): running,
    /// killed or failed. It stays until a later apply succeeds.
    pub pending: Option<String>,
}

impl Bundles {
    /// What destroy runs: the pending bundle, else the last good one.
    pub fn source(&self) -> Option<&str> {
        self.pending.as_deref().or(self.last_good.as_deref())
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

/// What admission pinned for a create; empty for a destroy.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Pinned {
    pub composition: BTreeMap<String, Pin>,
    /// The infra stack repository's commit SHA.
    pub stack: Option<String>,
    /// Seconds the resolve took.
    pub resolve: Option<f64>,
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
    /// The overrides exactly as given, so a resume checks what the original
    /// call checked; absent in receipts of milestone 2 (rebuilt from
    /// `requested`).
    #[serde(default)]
    pub overrides: Option<Vec<String>>,
    /// The decision to admit, recorded (by a conditional write while
    /// `received`) before the journal is written: what a create pinned, empty
    /// for a destroy. Whoever resumes the receipt follows it; a refusal is
    /// recorded instead as `rejected`. Absent until decided, and in receipts
    /// of milestone 2.
    #[serde(default)]
    pub pinned: Option<Pinned>,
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
    /// The `expires_at` an expiry destroy was queued for (its actor is
    /// sandcastle itself): it enters the journal only while that expiry is
    /// still there. Null for every other command; absent before milestone 6.
    #[serde(default)]
    pub expiry: Option<String>,
}

/// What `get` and `wait` answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub result: ResultBlock,
    pub step: Option<String>,
    /// Executions started for the current seq.
    pub starts: u64,
    pub superseded_by: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::without_paths;

    #[test]
    fn failure_messages_lose_local_paths_and_keep_urls() {
        for (message, shown) in [
            (
                "hello: buildx build failed (exit status: 1); log /home/u/data/logs/build-k-a.log",
                "hello: buildx build failed (exit status: 1)",
            ),
            (
                "prepare /d/work/demo/infra/stack: No such file or directory",
                "prepare <local path>: No such file or directory",
            ),
            (
                "bundle: read \"/d/work/demo/destroy\" failed (/d/x/y)",
                "bundle: read \"<local path>\" failed (<local path>)",
            ),
            (
                "cannot run /d/iac-cache/1.2.3/tofu",
                "cannot run <local path>",
            ),
            ("dest=/d/work/x", "dest=<local path>"),
            (
                "http://host.docker.internal:4100/health never became healthy",
                "http://host.docker.internal:4100/health never became healthy",
            ),
            (
                "unknown ref feature/x of o/hello",
                "unknown ref feature/x of o/hello",
            ),
            ("a / b and /single", "a / b and /single"),
        ] {
            assert_eq!(without_paths(message), shown, "{message}");
        }
    }
}
