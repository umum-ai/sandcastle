//! The integration tests of this crate, one binary: each file is a module
//! here, so the dependencies are linked once, not once per file.

mod acceptance;
mod again;
mod app_tokens;
mod asset_check;
mod asset_sweep;
mod assets;
mod attention;
mod auth;
mod authorize;
mod build_secrets;
mod builds;
mod bundles;
mod closed_basis;
mod closure;
mod comment_approvals;
mod comment_stagings;
mod comments;
mod comments_fake;
mod compare_links;
// The harness: `common/mod.rs`, which the CLI's tests share, and what only
// these tests use of it.
#[path = "common/server.rs"]
mod common;
mod config;
mod documents;
mod events;
mod failures;
mod iac;
mod lifecycle;
mod linked;
mod parallel;
mod pr_comments;
mod pulls;
mod pulls_fake;
mod read_state;
mod receipts;
mod receipts_late;
mod reclaim;
mod recovery;
mod redelivery;
mod refresh;
mod remote_modules;
mod removal;
mod reply_claims;
mod rest;
mod roots;
mod scoped;
mod scoped_tokens;
mod service_modules;
mod skills;
mod staging_timeouts;
mod store_faults;
mod supersession;
mod surface;
mod surface_basis;
mod sweep;
mod trust;
mod watermark;
mod webhook;
