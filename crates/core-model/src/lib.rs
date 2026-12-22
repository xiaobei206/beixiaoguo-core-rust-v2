//! Platform-neutral DTOs, resource configuration, and stable error contracts.
//!
//! The types in this crate contain no I/O, runtime, UI, or platform bindings.

#![forbid(unsafe_code)]

pub mod catalog;
pub mod config;
pub mod device;
pub mod errors;
pub mod go_time;
pub mod profile;
mod serde_helpers;

pub use catalog::{CatalogItem, CatalogPage, CatalogSearchOptions};
pub use config::{CoreConfig, ResolvedConfig};
pub use device::{DeviceDescriptor, DeviceProfile, RegistrationResult};
pub use errors::{CoreError, ErrorCode, error_code_of};
pub use go_time::GoTime;
pub use profile::Profile;
