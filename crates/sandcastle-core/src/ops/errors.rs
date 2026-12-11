//! The error an operation answers with, as `<code>: <message>`.

use std::fmt;

use crate::store::StoreError;

/// An error the caller gets back as `<code>: <message>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpError {
    /// Machine-readable error code, such as `invalid_name` or
    /// `request_id_reused`.
    ///
    /// See `docs/reference/errors.md`.
    pub code: String,
    pub message: String,
}

impl fmt::Display for OpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub(super) fn err(code: &str, message: impl Into<String>) -> OpError {
    OpError {
        code: code.into(),
        message: message.into(),
    }
}

impl From<StoreError> for OpError {
    fn from(e: StoreError) -> Self {
        err("internal", e.to_string())
    }
}

pub(super) fn no_config() -> OpError {
    err(
        "no_config",
        "no config is approved yet: an approver approves the pending config (approve-config <id>)",
    )
}
