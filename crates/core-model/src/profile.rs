//! Opaque persisted profile payload with nil-versus-empty preservation.

use std::fmt;

/// Opaque versioned persistence payload.
///
/// None represents a Go nil byte slice; Some(Vec::new()) represents a
/// non-nil empty byte slice. The storage boundary must preserve this distinction.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct Profile {
    pub schema_version: u16,
    pub data: Option<Vec<u8>>,
}

impl Profile {
    /// Creates a profile snapshot without sharing caller-owned storage.
    pub fn new(schema_version: u16, data: Option<Vec<u8>>) -> Self {
        Self {
            schema_version,
            data,
        }
    }

    /// Returns a defensive copy, preserving nil versus empty.
    pub fn snapshot(&self) -> Self {
        Self {
            schema_version: self.schema_version,
            data: self.data.clone(),
        }
    }
}

impl fmt::Debug for Profile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Profile")
            .field("schema_version", &self.schema_version)
            .field("data_len", &self.data.as_ref().map_or(0, Vec::len))
            .field("data_present", &self.data.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::Profile;

    #[test]
    fn snapshots_preserve_nil_and_empty_payloads() {
        let nil = Profile::new(1, None);
        let empty = Profile::new(1, Some(Vec::new()));
        assert_eq!(nil.snapshot().data, None);
        assert_eq!(empty.snapshot().data, Some(Vec::new()));
    }

    #[test]
    fn debug_output_does_not_expose_profile_bytes() {
        let profile = Profile::new(1, Some(b"synthetic-secret-profile".to_vec()));
        let debug = format!("{profile:?}");
        assert!(!debug.contains("synthetic-secret-profile"));
        assert!(debug.contains("data_len"));
    }
}
