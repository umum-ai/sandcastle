//! The core of sandcastle: the domain model and records, the core operations
//! and the converge run, on the provider traits of PRD §8 and an injected
//! clock. Adapters implement the traits.

pub mod again;
pub mod answer;
pub mod assets;
pub mod basis;
pub mod binaries;
pub mod builds;
pub mod bundles;
pub mod clock;
pub mod closure;
pub mod config;
pub mod control;
pub mod events;
pub mod faults;
pub mod kinds;
pub mod logs;
pub mod ops;
pub mod pkce;
pub mod process;
pub mod providers;
pub mod receipts;
pub mod reclaim;
pub mod refresh;
pub mod replies;
pub mod roots;
pub mod staging;
pub mod store;
pub mod sweep;
pub mod trust;
pub mod watermark;
pub mod webhook;
