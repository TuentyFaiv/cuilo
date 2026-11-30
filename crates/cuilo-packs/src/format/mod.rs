//! Turning downloaded bytes into pack files: `.tar.gz` and `.tar` archives, and registry items.

mod archive;
mod registry;

pub use archive::ArchiveError;
pub use archive::write as write_archive;
pub(crate) use archive::{subtree, unpack, unpack_tar};
pub(crate) use registry::{Items, Project, pack_files};

#[cfg(test)]
pub(crate) use archive::tests as archive_tests;
