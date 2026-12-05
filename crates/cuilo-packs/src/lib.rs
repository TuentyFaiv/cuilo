//! Pack sources for `cuilo`: official packs, folders, GitHub tags, HTTPS tarballs and git repositories,
//! verified against the lockfile hash and the user's trusted ML-DSA-87 signing keys.
//!
//! Network sources need the default `remote` feature; without it they load only from the cache.

pub mod attestation;
pub mod directory;
mod error;
mod format;
mod policy;
mod requirements;
mod resolver;
pub mod revocations;
pub mod signing;
mod spec;
mod store;
pub mod transport;

pub use error::SourceError;
pub use format::write_archive;
pub use policy::PolicyDownload;
pub use requirements::{Offered, RequirementError, Wanted};
pub use resolver::{Resolver, listed_source};
pub use revocations::Revocations;
pub use signing::Trust;
pub use spec::{PackSpec, SpecError};
pub use store::{Cache, Library};
pub use transport::Credentials;
