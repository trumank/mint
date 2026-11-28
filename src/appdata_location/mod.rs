//! Relocate config, cache and data together before logging or state initialization.

mod cleanup;
mod identity;
mod journal;
mod manifest;
mod migration;
mod paths;
mod restart;
mod schedule;
mod startup;

#[cfg(test)]
mod tests;

pub(crate) use cleanup::keep_old_files;
pub(crate) use journal::{Destination, Location};
pub use paths::default_dirs;
pub(crate) use restart::request_restart;
pub use restart::restart_executable;
pub(crate) use schedule::{cancel, schedule, set_delete_old_empty_folders};
pub use startup::activate;
pub(crate) use startup::{enabled, load};
