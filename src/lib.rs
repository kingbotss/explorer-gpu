//! Filesystem and session logic, independent of the GUI and third-party crates.
pub mod archive;
pub mod batch;
mod checksum;
pub mod compare;
pub mod duplicates;
pub mod editor;
#[cfg(test)]
mod features_tests;
pub mod fs;
pub mod git;
pub mod interaction;
mod local_time;
pub mod media;
pub mod recovery;
pub mod screenshots;
pub mod search;
pub mod session;
pub mod storage;
pub mod terminal;
pub mod text;
pub mod trash;
pub mod views;
pub mod watch;
