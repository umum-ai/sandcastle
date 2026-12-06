//! The integration tests of this crate, one binary: each file is a module
//! here, so the dependencies are linked once, not once per file.

mod acceptance;
mod asset_sweep;
mod assets;
mod attention;
mod auth;
mod authorize;
mod builds;
mod bundles;
mod closure;
mod comment_stagings;
mod comments;
mod comments_fake;
mod common;
mod config;
mod documents;
mod events;
mod failures;
mod iac;
mod lifecycle;
mod parallel;
mod pr_comments;
mod pulls;
mod receipts;
mod reclaim;
mod recovery;
mod refresh;
mod remote_modules;
mod removal;
mod rest;
mod service_modules;
mod supersession;
mod surface;
mod sweep;
mod trust;
mod webhook;
