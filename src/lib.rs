//! Filesystem and session logic, independent of the GUI and third-party crates.
pub mod batch;
pub mod compare;
mod checksum;
pub mod duplicates;
pub mod editor;
pub mod fs;
pub mod interaction;
pub mod media;
pub mod recovery;
#[cfg(test)]
mod features_tests;
pub mod search;
pub mod session;
pub mod text;
pub mod trash;
pub mod watch;
