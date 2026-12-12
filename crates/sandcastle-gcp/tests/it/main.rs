//! The integration tests of this crate, one binary: each file is a module
//! here, so the dependencies are linked once, not once per file.

mod actions;
mod asset_check;
mod assets;
mod build;
mod build_assets;
mod build_token;
mod bundle_download;
mod contract;
mod contract_stale_job;
mod credentials;
mod executor;
mod images;
mod jobs;
mod jobs_again;
mod process;
mod reads_again;
mod remnants;
mod state;
mod storage;
