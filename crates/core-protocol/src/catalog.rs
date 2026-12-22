//! V103 catalog search wire adapter and bounded response parsers.
//! This first M3 vertical slice implements search, suggestions and search cues.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

use md5::{Digest, Md5};

use core_model::{
    CatalogItem, CatalogPage, CatalogSearchOptions, CoreError, DeviceProfile, ErrorCode, GoTime,
};
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::transport::{HttpRequest, parse_absolute_url};

include!("catalog/models.rs");
include!("catalog/v103_catalog.rs");
include!("catalog/tests.rs");
include!("catalog/person_works.rs");
include!("catalog/post_m8_query_escape_regressions.rs");
