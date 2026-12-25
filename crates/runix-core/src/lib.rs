//! Pure, OS-independent building blocks for `runix`.
//!
//! Nothing in this crate performs syscalls: parsing, state transitions and
//! CLI argument handling live here so they can be tested with plain
//! `cargo test` on any host.

pub mod cli;
pub mod paths;
pub mod protocol;
pub mod state;
pub mod units;

pub use cli::Config;
pub use state::{ChildExit, InvalidTransition, RunMode, ServiceState};
pub use units::{Unit, UnitGraph, UnitLoader};

/// Version of the workspace crate.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
