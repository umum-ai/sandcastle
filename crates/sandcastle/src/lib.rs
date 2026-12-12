//! The `sandcastle` binary uses [`cli`] for client commands, including
//! offline [`validate`] and GitHub App creation. Instance commands use
//! REST under `/v1` and the instance's OAuth endpoints.
//!
//! [`local`] and [`gcp`] configure each adapter for `serve`, `reconcile`
//! and `converge`. Both share the entry points in [`serve`] for the
//! HTTP service and reconciler.

pub mod builders;
pub mod cli;
pub mod gcp;
pub mod local;
pub mod serve;
pub mod validate;
