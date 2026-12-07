//! The `sandcastle` binary's command-line client (PRD §6.4): its commands
//! talk to an instance over REST under `/v1` and its OAuth endpoints only,
//! but `validate`, which checks a config and checkouts offline; and what the
//! local adapter's `serve`, `reconcile` and `converge` start from ([`local`]).

pub mod cli;
pub mod local;
pub mod validate;
