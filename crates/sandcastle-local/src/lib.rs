//! The local adapter (development, `stack-up`, the end-to-end tests): a
//! filesystem Store, child processes as executions, standalone `buildx` on
//! the local Docker, HTTP probes, and the fake GitHub of the demo project.

pub mod adapters;
pub mod env_file;
pub mod fake_github;
pub mod gate;
pub mod new_files;
pub mod process;
pub mod read_state;
pub mod registry;
pub mod secrets;
pub mod state;
pub mod store;
pub mod watchdog;
