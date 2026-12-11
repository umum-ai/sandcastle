//! The `sandcastle` binary's command-line client (PRD §6.4): its commands
//! talk to an instance over REST under `/v1` and its OAuth endpoints only,
//! but `validate`, which checks a config and checkouts offline; and what the
//! local adapter's `serve`, `reconcile` and `converge` start from ([`local`]),
//! the `gcp` adapter's ([`gcp`]), and `serve` and `reconcile` on either
//! ([`serve`]).

pub mod cli;
pub mod gcp;
pub mod local;
pub mod serve;
pub mod validate;
