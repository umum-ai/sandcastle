//! The integration tests of this crate, one binary: each file is a module
//! here, so the dependencies are linked once, not once per file.

mod app_credentials;
mod asset_links;
mod bootstrap_gcp;
mod bootstrap_gcp_build_secrets;
mod bootstrap_gcp_env_secrets;
mod bootstrap_gcp_logs;
mod bootstrap_gcp_read_state;
mod bootstrap_gcp_roots;
mod bootstrap_gcp_tick;
mod cli;
#[path = "../../../sandcastle-server/tests/it/common/mod.rs"]
mod common;
mod demo_infra;
mod demo_infra_build_secret;
mod demo_infra_gcp;
mod demo_modules;
mod gcp;
mod gcp_assets;
mod gcp_build_secrets;
mod gcp_build_secrets_reach;
mod gcp_build_token;
mod gcp_builds;
mod gcp_grace;
mod gcp_import;
mod gcp_installations;
mod gcp_launch;
mod gcp_migrations;
mod gcp_module;
mod gcp_read_state;
mod gcp_read_state_runs;
mod gcp_recovery;
mod gcp_recovery_late;
mod gcp_recovery_locks;
mod gcp_recovery_migrate;
mod gcp_recovery_remnant;
mod gcp_remnants;
mod gcp_removal;
mod gcp_removal_late_asset;
mod gcp_roots_launch;
mod gcp_roots_saved_plan;
mod gcp_secrets;
mod gcp_secrets_reach;
mod gcp_serve;
mod gcp_staging;
mod gcp_token;
mod gcp_world;
#[path = "stand/handler.rs"]
mod handler;
mod local_import;
mod local_import_read_state;
mod stack_lib;
mod stand;
mod stand_build;
mod validate;
