//! Types shared by the provider adapter and the sync core, and the
//! account-ownership checks for state files.

pub mod db;
pub mod error;
pub(crate) mod full;
pub mod types;

pub use types::AssetMetadata;
