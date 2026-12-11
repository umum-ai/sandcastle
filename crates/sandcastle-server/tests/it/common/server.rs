//! The harness of this crate's tests: the one shared with the CLI's tests
//! (`mod.rs`, which they include by `#[path]`), and what only these tests use,
//! in files the CLI's test binary never compiles.

#[path = "doubles.rs"]
mod doubles;
#[path = "flow.rs"]
mod flow;
#[path = "runs.rs"]
mod runs;
#[path = "mod.rs"]
mod shared;

pub use doubles::*;
pub use shared::*;

/// The browser of the shared harness, and the requests of the flow only these
/// tests send.
pub mod browser {
    pub use super::flow::*;
    pub use super::shared::browser::*;
}
