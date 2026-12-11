//! All interfaces share the `receipts/<request-id>` namespace.
//!
//! Create and destroy write a receipt before resolution and admission. Retries get
//! the first handle or refusal even if the staging has since changed.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    staging::{Op, Status},
    store::{Store, StoreError},
};

pub const RECEIPTS: &str = "receipts/";

#[must_use]
pub fn receipt_key(id: &str) -> String {
    format!("{RECEIPTS}{id}")
}

/// The code a stale command is answered with, its receipt
/// [`State::Superseded`].
pub const SUPERSEDED: &str = "superseded";

/// What a request id names: the operation, the staging and the overrides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub op: Op,
    pub name: String,
    pub overrides: BTreeMap<String, String>,
    /// The issue or pull request the command names: a comment's own, or one
    /// given over MCP, REST or the CLI; none without one.
    pub basis: Option<crate::basis::Basis>,
    /// The basis is a pull request (the delivery said so): only then is
    /// GitHub asked for its head branch at admission.
    pub pull: bool,
}

impl Command {
    /// The same command: the operation, the name, the overrides
    /// and the basis. `pull` is how a delivery described the basis, not what
    /// the command asks: a comment on a PR and a REST command naming that
    /// PR under one request id are one command.
    #[must_use]
    pub fn same(&self, other: &Self) -> bool {
        (self.op, &self.name, &self.overrides, &self.basis)
            == (other.op, &other.name, &other.overrides, &other.basis)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Received,
    Admitted,
    Rejected,
    /// A stale command was refused with [`SUPERSEDED`] at admission, or
    /// a newer seq superseded an admitted one. The original answer
    /// distinguishes the two cases.
    Superseded,
    /// Not written yet.
    Done,
}

/// The first answer to the command, answered again to every retry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Handle {
        name: String,
        seq: u64,
        status: Status,
    },
    Refusal {
        code: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    /// The account the command was authenticated as.
    pub actor: String,
    /// `mcp`, `api` (REST), `cli` (REST marked by the CLI) or `comment`.
    pub surface: String,
    pub command: Command,
    /// RFC3339 UTC: a comment's `created_at`, else the injected clock's
    /// time when the receipt was written.
    pub issued_at: String,
    pub state: State,
    /// Set with `admitted` or `rejected`.
    pub answer: Option<Answer>,
    /// The process admitting it (`serve`, `sandcastle reconcile`): the one
    /// that wrote it, or one that took it over once that one was dead. No
    /// other process settles it while the admitter lives.
    pub admitter: String,
}

/// A request id must match `[A-Za-z0-9][A-Za-z0-9._-]{0,127}` so the
/// receipt key stays a single path component under `receipts/`.
#[must_use]
pub fn valid_request_id(id: &str) -> bool {
    let b = id.as_bytes();
    (1..=128).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

/// A request id for a command sent without one: 32 random hex digits.
///
/// # Errors
///
/// When the system has no random bytes to give.
pub fn new_request_id() -> Result<String, StoreError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| StoreError::Io(format!("random id: {e}")))?;
    Ok(crate::bundles::hex::encode(&bytes))
}

/// The receipt of the request `id` with its generation; `None` when there is none.
///
/// # Errors
///
/// When the Store fails or the receipt does not parse.
pub fn read(store: &dyn Store, id: &str) -> Result<Option<(u64, Receipt)>, StoreError> {
    let Some(record) = store.get(&receipt_key(id))? else {
        return Ok(None);
    };
    let receipt = serde_json::from_slice(&record.value)
        .map_err(|e| StoreError::Io(format!("{}: {e}", receipt_key(id))))?;
    Ok(Some((record.generation, receipt)))
}

/// Writes `receipt` if the record is still at `generation` (0: only if
/// absent); `false` when another write came first.
///
/// # Panics
///
/// When the receipt does not serialize, which no receipt fails to do.
///
/// # Errors
///
/// When the Store fails, other than by a conflicting generation.
pub fn put(
    store: &dyn Store,
    id: &str,
    receipt: &Receipt,
    generation: u64,
) -> Result<bool, StoreError> {
    let value = serde_json::to_vec(receipt).expect("a receipt serializes");
    match store.put(&receipt_key(id), &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Marks an admitted receipt superseded when a newer seq replaces its seq.
/// Retries still get the original handle.
///
/// A receipt not settled yet is written again unchanged: its admitter's conditional write of the answer
/// then fails, and it reads the supersession from the journal before it
/// writes again. Any other receipt is left as it is.
///
/// # Errors
///
/// When the Store fails or the receipt does not parse.
pub fn supersede(store: &dyn Store, id: &str) -> Result<(), StoreError> {
    while let Some((generation, mut receipt)) = read(store, id)? {
        match (receipt.state, &receipt.answer) {
            (State::Admitted, _) => receipt.state = State::Superseded,
            (_, None) => {}
            _ => break,
        }
        if put(store, id, &receipt, generation)? {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ids_are_safe_path_components_of_at_most_128_bytes() {
        let longest = "a".repeat(128);
        for ok in ["a", "0", "A.b_c-d", "r-1", longest.as_str()] {
            assert!(valid_request_id(ok), "{ok}");
        }
        let too_long = "a".repeat(129);
        for bad in [
            "",
            ".a",
            "-a",
            "_a",
            "a/b",
            "a b",
            "../a",
            "é",
            too_long.as_str(),
        ] {
            assert!(!valid_request_id(bad), "{bad}");
        }
        assert!(valid_request_id(&new_request_id().unwrap()));
    }
}
