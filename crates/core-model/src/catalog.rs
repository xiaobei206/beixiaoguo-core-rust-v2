//! Public catalog DTOs in the M1 vertical slice.

use serde::{Deserialize, Serialize};

use crate::go_time::GoTime;
use crate::serde_helpers::{bool_or_null, i64_or_null, is_false, is_zero_i64, string_or_null};

/// Search input. Go's exported struct fields have no explicit JSON tags.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogSearchOptions {
    #[serde(rename = "Query", default, deserialize_with = "string_or_null")]
    pub query: String,
    #[serde(rename = "Cursor", default, deserialize_with = "string_or_null")]
    pub cursor: String,
    #[serde(rename = "PageSize", default, deserialize_with = "i64_or_null")]
    pub page_size: i64,
    #[serde(rename = "Filters", default)]
    pub filters: Option<Vec<String>>,
}

/// Minimal player-independent catalog row.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogItem {
    #[serde(default, deserialize_with = "string_or_null")]
    pub id: String,
    #[serde(default, deserialize_with = "string_or_null")]
    pub title: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "string_or_null"
    )]
    pub description: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "string_or_null"
    )]
    pub cover_url: String,
    // Go time.Time remains present in JSON even with an omitempty tag.
    #[serde(default)]
    pub cover_expires_at: GoTime,
    #[serde(
        default,
        skip_serializing_if = "is_zero_i64",
        deserialize_with = "i64_or_null"
    )]
    pub episode_count: i64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_album: bool,
}

/// A page preserves nil (null) and allocated-empty ([]) item slices.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogPage {
    #[serde(default)]
    pub items: Option<Vec<CatalogItem>>,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "string_or_null"
    )]
    pub cursor: String,
    #[serde(default, deserialize_with = "bool_or_null")]
    pub has_more: bool,
}
