//! The integration tests of this crate, one binary: each file is a module
//! here, so the dependencies are linked once, not once per file.

mod collector;
mod downloads;
mod registry;
#[path = "../../../sandcastle-github/tests/it/scripted.rs"]
mod scripted;
