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

const DEFAULT_API_ORIGIN: &str = "https://api5-normal-sinfonlinea.fqnovel.com";
const ALBUM_PATH: &str = "/novel/player/album_detail/v1/";
const SERIES_DETAIL_PATH: &str = "/novel/player/video_detail/v1/";
const SERIES_DETAIL_VIDEO_LIMIT: usize = 100;
const SERIES_DETAIL_EPISODE_LIMIT: usize = 2_000;
const SERIES_DETAIL_SUBTITLE_LIMIT: usize = 16;
const SERIES_DETAIL_SECONDARY_LIMIT: usize = 64;
const SERIES_DETAIL_NOVEL_SHOW_AT_LIMIT: usize = 64;
const SERIES_DETAIL_TEXT_LIMIT: usize = 512;
const SERIES_DETAIL_PLAYBACK_VERSION_CODE: &str = "74332";
const SERIES_DETAIL_PLAYBACK_VERSION_NAME: &str = "7.4.3.32";
const SERIES_BATCH_PATH: &str = "/novel/player/multi_video_detail/player/v1";
const SERIES_BATCH_CHUNK_LIMIT: usize = 10;
const SERIES_BATCH_UNIQUE_LIMIT: usize = 20;
const SERIES_BATCH_INPUT_LIMIT: usize = 40;
const SERIES_BATCH_DEFAULT_REQUEST_BUDGET: usize = 10;
const SERIES_BATCH_MAX_REQUEST_BUDGET: usize = 64;
const SERIES_BATCH_RESPONSE_LIMIT: usize = 10;
const SERIES_BATCH_JSON_DEPTH_LIMIT: usize = 64;
const SEARCH_PATH: &str = "/reading/bookapi/search/tab/v";
const SUGGESTIONS_PATH: &str = "/reading/bookapi/search/suggest/v1/";
const CUES_PATH: &str = "/reading/bookapi/search/cue/v1/";
const HOT_SEARCH_PATH: &str = "/reading/bookapi/plan/v1/";
const NEW_RELEASES_PATH: &str = "/reading/user/subscribe/list/v1/";
const NEW_RELEASES_ITEM_LIMIT: usize = 50;
const NEW_RELEASES_DAY_LIMIT: usize = 31;
const NEW_RELEASES_CATEGORY_LIMIT: usize = 20;
const NEW_RELEASES_TEXT_LIMIT: usize = 512;
const NEW_RELEASES_SESSION_LIMIT: usize = 256;
const NEW_RELEASES_CURSOR_LIMIT: usize = 4096;
const NEW_RELEASES_OFFSET_LIMIT: usize = 100_000;
const NEW_RELEASES_TIMESTAMP_LIMIT: i64 = 4_102_444_800;
const CATEGORY_FRONT_PATH: &str = "/reading/bookapi/new_category/front/v1/";
const CATEGORY_LANDING_PATH: &str = "/reading/bookapi/new_category/landing/v1/";
const CATEGORY_ID_LIMIT: usize = 24;
const CATEGORY_ITEM_LIMIT: usize = 20;
const CATEGORY_TAB_LIMIT: usize = 10;
const CATEGORY_FILTER_GROUP_LIMIT: usize = 4;
const CATEGORY_FILTER_OPTION_LIMIT: usize = 30;
const CATEGORY_CURSOR_LIMIT: usize = 2048;
const CATEGORY_OFFSET_LIMIT: usize = 100_000;
const CATEGORY_TEXT_LIMIT: usize = 512;

const RANK_GROUP_LIMIT: usize = 100;
const RANK_ITEM_LIMIT: usize = 100;
// The rank endpoint has an 8 MiB response cap. Permit realistic catalog metadata
// trees while keeping the preflight allocation/CPU and recursive walk explicitly bounded.
const RANK_TREE_NODE_LIMIT: usize = 16_384;
const RANK_TREE_DEPTH_LIMIT: usize = 32;
const RANK_OFFSET_LIMIT: i64 = 100_000;
const RANK_DEFAULT_CELL_ID: &str = "7224069876808155173";

const SHORT_RANK_PATH: &str = "/reading/bookapi/bookmall/cell/change/v1/";
const SHORT_RANK_CELL_ID: &str = "7470092475068071998";
const SHORT_RANK_ACTORS: &str = "ranklist_celebrity";
const SHORT_RANK_OFFSET_LIMIT: usize = 100_000;
const SHORT_RANK_SEEN_LIMIT: usize = 100;
const SHORT_RANK_SESSION_LIMIT: usize = 256;
const SHORT_RANK_CURSOR_LIMIT: usize = 4096;
const SHORT_RANK_ITEM_LIMIT: usize = 20;
const SHORT_RANK_SELECTOR_LIMIT: usize = 20;
const SHORT_RANK_TOTAL_BOARD_LIMIT: usize = 128;
const SHORT_RANK_TEXT_LIMIT: usize = 256;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogShortRankOptions {
    pub content: String,
    pub board: String,
    pub cursor: String,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogRankContent {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub selected: bool,
    pub boards: Vec<CatalogRankBoard>,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogRankBoard {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub selected: bool,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogRankChange {
    pub kind: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub places: i64,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogShortRankItem {
    pub position: usize,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub rank: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub series_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover_url: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub episode_count: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub score: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub promoted: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub actor_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub actor: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub avatar_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub intro: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<CatalogRankChange>,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogShortRankResponse {
    #[serde(default)]
    pub contents: Vec<CatalogRankContent>,
    #[serde(default)]
    pub items: Vec<CatalogShortRankItem>,
    #[serde(skip)]
    pub next_offset: usize,
    pub has_more: bool,
    #[serde(skip)]
    pub session_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogShortRankPage {
    pub contents: Vec<CatalogRankContent>,
    pub content: String,
    pub board: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    pub items: Vec<CatalogShortRankItem>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cursor: String,
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogShortRankCursor {
    pub version: u8,
    pub offset: usize,
    pub seen: Vec<String>,
    pub session: String,
    pub content: String,
    pub board: String,
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogShortRankResolvedOptions {
    pub content: String,
    pub board: String,
    pub offset: usize,
    pub seen: Vec<String>,
    pub session: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct ShortRankCursorWire {
    #[serde(rename = "v")]
    version: u8,
    #[serde(rename = "o")]
    offset: usize,
    #[serde(rename = "s", default, skip_serializing_if = "Vec::is_empty")]
    seen: Vec<String>,
    #[serde(rename = "x", default, skip_serializing_if = "String::is_empty")]
    session: String,
    #[serde(rename = "c")]
    content: String,
    #[serde(rename = "b", default, skip_serializing_if = "String::is_empty")]
    board: String,
}

const DISCOVER_TAB_PATH: &str = "/reading/bookapi/bookmall/tab/v1/";
const DISCOVER_CELL_CHANGE_PATH: &str = "/reading/bookapi/bookmall/cell/change/v1/";
const DISCOVER_CURSOR_LIMIT: usize = 4096;
const DISCOVER_SESSION_LIMIT: usize = 256;
const DISCOVER_OFFSET_LIMIT: usize = 100_000;
const DISCOVER_ITEM_LIMIT: usize = 100;
const DISCOVER_AUXILIARY_LIMIT: usize = 100;
const DISCOVER_DEPTH_LIMIT: usize = 12;
const DISCOVER_AGGREGATE_LIMIT: usize = 512;

const CATEGORY_FILTER_KEYS: [(&str, &str); 4] = [
    ("book_status", "book_status"),
    ("sort_by", "sort_by"),
    ("sub_category", "sub_category_id"),
    ("word_type", "word_number"),
];
const SERIES_SEASONS_PATH: &str = "/reading/bookapi/plan/v1/";
const SERIES_SEASONS_SHOW_TYPE: i64 = 547;
const SERIES_SEASONS_CELL_LIMIT: usize = 128;
const SERIES_SEASONS_ROW_LIMIT: usize = 100;
const SERIES_RECOMMENDATIONS_SHOW_TYPE: i64 = 160;
const SERIES_RECOMMENDATIONS_ROW_LIMIT: usize = 100;
const RESPONSE_LIMIT: usize = 8 * 1024 * 1024;
const COLLECTION_LIMIT: usize = 100;
const FILTER_LIMIT: usize = 16;
const SEARCH_FILTERS: [&str; 5] = [
    "content_type_short_play",
    "content_type_dynamic_comic",
    "content_type_ai_dynamic_comic",
    "content_type_long_video",
    "search_range_unread",
];

/// One structured search suggestion returned by the v1.0.3 service.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogSuggestion {
    pub text: String,
    pub keyword: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub kind: i64,
}

/// One season row in a public album or series-season response.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogAlbumSeason {
    pub series_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub index: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover_url: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub episode_count: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub status: i64,
}

/// Public album metadata and its ordered, deduplicated season rows.
/// `cover_expires_at` intentionally serializes the Go zero time when absent.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogAlbum {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover_url: String,
    pub cover_expires_at: GoTime,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub season_count: i64,
    #[serde(default)]
    pub seasons: Vec<CatalogAlbumSeason>,
}

/// The selected related-work cell returned on a series detail page.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogSeriesRecommendations {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cell_title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session_id: String,
    pub items: Vec<CatalogItem>,
}

/// Public metadata for one series episode. Missing disable_play stays unknown.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogEpisode {
    pub id: String,
    pub series_id: String,
    pub number: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub duration_seconds: i64,
    pub playable: bool,
    pub playability_known: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub vertical: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_new: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover_url: String,
    pub cover_expires_at: GoTime,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub content_type: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub comment_count: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub digg_count: i64,
}

/// Public metadata for the novel associated with a series; no account or playback secrets.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogNovel {
    pub book_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub short_title: String,
    pub status: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub reads: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover_url: String,
    pub cover_expires_at: GoTime,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub show_at_episode: i64,
}

/// One labeled secondary metadata row. Unknown future kind values are preserved.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogSecondaryInfo {
    pub kind: i64,
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub schema: String,
}

/// Public series metadata and ordered episodes, with CatalogItem fields flattened.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogSeriesDetail {
    #[serde(flatten)]
    pub item: CatalogItem,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub status: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub pay_type: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub content_type: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub created_at_unix: i64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_multi_season: bool,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub season_index: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub related_album_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub related_novel_book_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub novel: Option<CatalogNovel>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub right_text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subtitles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secondary_infos: Vec<CatalogSecondaryInfo>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub platform: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub age_gate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub heat: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub play_count: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub follow_count: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub digg_count: i64,
    #[serde(default)]
    pub episodes: Vec<CatalogEpisode>,
}

/// A bounded execution plan for the V103 multi-series detail operation.
/// The request budget is shared by the operation's device preflight, chunks,
/// host fallback and legacy fallback when consumed by the stateful Core layer.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogSeriesBatchPlan {
    pub ids: Vec<String>,
    pub chunks: Vec<Vec<String>>,
    pub request_budget: usize,
}

impl CatalogSeriesBatchPlan {
    /// Reorders sparse batch rows to the caller's first-seen ID order.
    /// Missing rows are omitted; extra or identity-mismatched rows are rejected.
    /// Creates one shared network-attempt budget for the complete operation.
    /// The same tracker must be consumed by device preflight, batch requests,
    /// host fallback and legacy fallback; never create one tracker per chunk.
    pub fn request_budget_tracker(&self) -> Result<CatalogSeriesBatchRequestBudget, CoreError> {
        if self.ids.len() > SERIES_BATCH_UNIQUE_LIMIT
            || !(1..=SERIES_BATCH_MAX_REQUEST_BUDGET).contains(&self.request_budget)
        {
            return Err(protocol("catalog.series_batch.plan"));
        }
        let mut seen = HashSet::with_capacity(self.ids.len());
        for id in &self.ids {
            if !valid_catalog_series_id(id) || !seen.insert(id.as_str()) {
                return Err(protocol("catalog.series_batch.plan_ids"));
            }
        }
        let expected_chunks = self
            .ids
            .chunks(SERIES_BATCH_CHUNK_LIMIT)
            .map(|chunk| chunk.to_vec())
            .collect::<Vec<_>>();
        if self.chunks != expected_chunks {
            return Err(protocol("catalog.series_batch.plan_chunks"));
        }
        Ok(CatalogSeriesBatchRequestBudget {
            limit: self.request_budget,
            used: 0,
        })
    }

    pub fn ordered_results(
        &self,
        rows: &BTreeMap<String, CatalogSeriesDetail>,
    ) -> Result<Vec<CatalogSeriesDetail>, CoreError> {
        if self.ids.len() > SERIES_BATCH_UNIQUE_LIMIT
            || !(1..=SERIES_BATCH_MAX_REQUEST_BUDGET).contains(&self.request_budget)
        {
            return Err(protocol("catalog.series_batch.plan"));
        }
        let mut seen = HashSet::with_capacity(self.ids.len());
        for id in &self.ids {
            if !valid_catalog_series_id(id) || !seen.insert(id.as_str()) {
                return Err(protocol("catalog.series_batch.plan_ids"));
            }
        }
        let expected_chunks = self
            .ids
            .chunks(SERIES_BATCH_CHUNK_LIMIT)
            .map(|chunk| chunk.to_vec())
            .collect::<Vec<_>>();
        if self.chunks != expected_chunks {
            return Err(protocol("catalog.series_batch.plan_chunks"));
        }
        for (id, detail) in rows {
            if !seen.contains(id.as_str()) || detail.item.id != *id {
                return Err(protocol("catalog.series_batch.unrequested_row"));
            }
        }
        let mut ordered = Vec::with_capacity(rows.len());
        for id in &self.ids {
            if let Some(detail) = rows.get(id) {
                ordered.push(detail.clone());
            }
        }
        Ok(ordered)
    }
}

/// Mutable request counter shared by every network phase of a SeriesBatch call.
/// It is deliberately not cloneable or serializable: cloning/resetting it would
/// let fallback paths exceed the single operation-wide request budget.
#[derive(Debug, Eq, PartialEq)]
pub struct CatalogSeriesBatchRequestBudget {
    limit: usize,
    used: usize,
}

impl CatalogSeriesBatchRequestBudget {
    pub fn new(limit: usize) -> Result<Self, CoreError> {
        if !(1..=SERIES_BATCH_MAX_REQUEST_BUDGET).contains(&limit) {
            return Err(invalid("catalog.series_batch.request_budget"));
        }
        Ok(Self { limit, used: 0 })
    }

    pub const fn limit(&self) -> usize {
        self.limit
    }

    pub const fn used(&self) -> usize {
        self.used
    }

    pub const fn remaining(&self) -> usize {
        self.limit - self.used
    }

    /// Consumes one actual network exchange. Call once before each device
    /// preflight, chunk attempt, host fallback or legacy fallback request.
    pub fn try_consume_request(&mut self) -> Result<(), CoreError> {
        if self.used >= self.limit {
            return Err(invalid("catalog.series_batch.request_budget.exhausted"));
        }
        self.used += 1;
        Ok(())
    }
}

/// One released or upcoming entry in the public release calendar.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogNewRelease {
    pub series_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover_url: String,
    /// Go time.Time is serialized even when it contains the zero value.
    #[serde(default)]
    pub cover_expires_at: GoTime,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub episode_count: i64,
    pub online: bool,
    /// Go time.Time is serialized even when it contains the zero value.
    #[serde(default)]
    pub publish_at: GoTime,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub heat: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// Public release-calendar options. A non-empty cursor is opaque and date-bound.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogNewReleasesOptions {
    pub date: String,
    pub cursor: String,
}

/// One bounded page of the public release calendar.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogNewReleasesPage {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub date: String,
    pub dates: Vec<String>,
    pub items: Vec<CatalogNewRelease>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cursor: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct NewReleasesCursor {
    #[serde(rename = "v")]
    version: u8,
    #[serde(rename = "o")]
    offset: usize,
    #[serde(rename = "s")]
    session: String,
    #[serde(rename = "d")]
    date: String,
}

/// One classic book ranking group exposed by the BookMall ranking tab.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogRankGroup {
    pub id: String,
    pub name: String,
}

/// One normalized row in a classic ranking page.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogRankItem {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover_url: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub rank: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rank_score: String,
}

/// One classic ranking page. The next offset is omitted when zero, matching
/// Go's `json:"next_offset,omitempty"` contract.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogRankPage {
    pub items: Vec<CatalogRankItem>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub next_offset: i64,
}

/// Selects a ranking cell and zero-based page offset. An empty cell ID selects
/// the observed default classic ranking cell.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogRankRowsOptions {
    pub cell_id: String,
    pub offset: i64,
}

/// One supported anonymous bookmall channel, including distinct request and
/// response tab values used by the legacy service.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogDiscoverChannel {
    pub name: String,
    pub request_tab: String,
    pub response_tab: i64,
    pub bottom_tab: String,
}

/// Opaque service-issued continuation values for the bookmall cell feed.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogDiscoverContinuation {
    pub cell_id: String,
    pub session_id: String,
    pub client_template: String,
    pub show_type: String,
    pub tab_type: String,
    pub offset: usize,
}

/// Parsed preloaded tab content and the optional cell continuation.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogDiscoverTab {
    pub items: Vec<CatalogItem>,
    pub has_more: bool,
    pub continuation: Option<CatalogDiscoverContinuation>,
}

/// One parsed cell-change page before Core-level item deduplication.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogDiscoverChange {
    pub items: Vec<CatalogItem>,
    pub has_more: bool,
    pub next_offset: usize,
    pub session_id: String,
}

/// Caller selection. An empty channel means the default channel, or the
/// cursor-bound channel when continuing an existing feed.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogDiscoverOptions {
    pub channel: String,
    pub cursor: String,
}

/// Canonical resolved selection passed from the host runtime to the protocol.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogDiscoverResolvedOptions {
    pub channel: CatalogDiscoverChannel,
    pub continuation: Option<CatalogDiscoverContinuation>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct DiscoverCursorWire {
    #[serde(rename = "Channel", default)]
    channel: String,
    #[serde(rename = "CellID", default)]
    cell_id: String,
    #[serde(rename = "SessionID", default)]
    session_id: String,
    #[serde(rename = "ClientTemplate", default)]
    client_template: String,
    #[serde(rename = "ShowType", default)]
    show_type: String,
    #[serde(rename = "TabType", default)]
    tab_type: String,
    #[serde(rename = "Offset", default)]
    offset: usize,
}

/// A named audience tab or selectable category filter option.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogCategoryFilterOption {
    pub name: String,
    pub value: String,
}

/// One known filter group exposed by a category landing page.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogCategoryFilterGroup {
    pub key: String,
    pub options: Vec<CatalogCategoryFilterOption>,
}

/// Audience tabs for a novel category. The rows are loaded separately.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogCategories {
    pub category_id: String,
    pub default_tab: i64,
    pub tabs: Vec<CatalogCategoryFilterOption>,
}

/// A novel row returned by the category landing API.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogCategoryBook {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub words: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub score: String,
}

/// One bounded category landing page and its filter schema.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogCategoryLandingPage {
    pub category_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub filters: Vec<CatalogCategoryFilterGroup>,
    pub items: Vec<CatalogCategoryBook>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cursor: String,
}

/// Selected category tab and filters. A cursor resumes its bound selection.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogCategoryLandingOptions {
    pub tab: String,
    pub filters: BTreeMap<String, String>,
    pub cursor: String,
}

/// Normalized options used to build one category landing request.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogCategoryLandingRequestOptions {
    pub tab: String,
    pub filters: BTreeMap<String, String>,
    pub offset: usize,
}

/// Decoded category cursor state. Cursor encoding remains opaque to callers.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogCategoryLandingCursor {
    pub category_id: String,
    pub tab: String,
    pub filters: BTreeMap<String, String>,
    pub offset: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct CategoryLandingCursorWire {
    #[serde(rename = "v")]
    version: u8,
    #[serde(rename = "c")]
    category_id: String,
    #[serde(rename = "t")]
    tab: String,
    #[serde(rename = "f", default, skip_serializing_if = "BTreeMap::is_empty")]
    filters: BTreeMap<String, String>,
    #[serde(rename = "o")]
    offset: usize,
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

/// Bounded result of the v1.0.3 search landing page.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogHotSearch {
    pub guesses: Vec<CatalogHotItem>,
    pub boards: Vec<CatalogHotBoard>,
}

/// A themed hot-search board.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogHotBoard {
    pub name: String,
    pub items: Vec<CatalogHotItem>,
    pub topics: Vec<CatalogHotTopic>,
}

/// A ranked work in a guess list or hot-search board.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogHotItem {
    pub position: usize,
    pub series_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover_url: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub episode_count: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub content_type: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub search_score: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub heat: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tag: String,
}

/// A query topic shown within a hot-search board.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogHotTopic {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub query: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub heat: String,
}

/// Request builder/parser for the pinned v1.0.3 catalog endpoints in this slice.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct V103CatalogProtocol {
    pub api_origin: String,
    /// Independent origin for distribution/catalog filter routes.
    /// An empty value keeps the pinned v1.0.3 default host.
    pub distribution_origin: String,
    pub device_type: String,
}

impl Default for V103CatalogProtocol {
    fn default() -> Self {
        Self {
            api_origin: DEFAULT_API_ORIGIN.to_owned(),
            distribution_origin: DEFAULT_API_ORIGIN.to_owned(),
            device_type: "phone".to_owned(),
        }
    }
}

impl V103CatalogProtocol {
    pub fn resolve_short_rank_options(
        options: &CatalogShortRankOptions,
    ) -> Result<CatalogShortRankResolvedOptions, CoreError> {
        let mut content = options.content.trim().to_owned();
        let mut board = options.board.trim().to_owned();
        let mut offset = 0;
        let mut seen = Vec::new();
        let mut session = String::new();
        if let Some(cursor) = Self::decode_short_rank_cursor(&options.cursor)? {
            if (!content.is_empty() && content != cursor.content)
                || (!board.is_empty() && board != cursor.board)
            {
                return Err(invalid("catalog.short_rank.cursor_binding"));
            }
            content = cursor.content;
            board = cursor.board;
            offset = cursor.offset;
            seen = cursor.seen;
            session = cursor.session;
        }
        if content.is_empty() {
            content = "all".to_owned();
        }
        if !valid_short_rank_selector(&content)
            || (!board.is_empty() && !valid_short_rank_selector(&board))
        {
            return Err(invalid("catalog.short_rank.selector"));
        }
        Ok(CatalogShortRankResolvedOptions {
            content,
            board,
            offset,
            seen,
            session,
        })
    }

    pub fn encode_short_rank_cursor(cursor: &CatalogShortRankCursor) -> Result<String, CoreError> {
        validate_short_rank_cursor(cursor, false)?;
        let wire = ShortRankCursorWire {
            version: cursor.version,
            offset: cursor.offset,
            seen: cursor.seen.clone(),
            session: cursor.session.clone(),
            content: cursor.content.clone(),
            board: cursor.board.clone(),
        };
        let payload =
            serde_json::to_vec(&wire).map_err(|_| protocol("catalog.short_rank.cursor_encode"))?;
        let token = format!("sr1.{}", encode_url_safe_base64(&payload));
        if token.len() > SHORT_RANK_CURSOR_LIMIT {
            return Err(invalid("catalog.short_rank.cursor_size"));
        }
        Ok(token)
    }

    pub fn decode_short_rank_cursor(
        token: &str,
    ) -> Result<Option<CatalogShortRankCursor>, CoreError> {
        if token.is_empty() {
            return Ok(None);
        }
        if token.len() > SHORT_RANK_CURSOR_LIMIT {
            return Err(invalid("catalog.short_rank.cursor"));
        }
        let encoded = token
            .strip_prefix("sr1.")
            .ok_or_else(|| invalid("catalog.short_rank.cursor"))?;
        let payload = decode_url_safe_base64(encoded)
            .filter(|bytes| encode_url_safe_base64(bytes) == encoded)
            .ok_or_else(|| invalid("catalog.short_rank.cursor"))?;
        let wire: ShortRankCursorWire =
            serde_json::from_slice(&payload).map_err(|_| invalid("catalog.short_rank.cursor"))?;
        let cursor = CatalogShortRankCursor {
            version: wire.version,
            offset: wire.offset,
            seen: wire.seen,
            session: wire.session,
            content: wire.content,
            board: wire.board,
        };
        validate_short_rank_cursor(&cursor, true)?;
        Ok(Some(cursor))
    }

    pub fn build_short_rank_request(
        &self,
        profile: &DeviceProfile,
        options: &CatalogShortRankResolvedOptions,
        timestamp_ms: u64,
    ) -> Result<HttpRequest, CoreError> {
        if timestamp_ms == 0
            || !valid_short_rank_selector(&options.content)
            || (!options.board.is_empty() && !valid_short_rank_selector(&options.board))
            || options.offset > SHORT_RANK_OFFSET_LIMIT
            || options.seen.len() > SHORT_RANK_SEEN_LIMIT
            || options.session.len() > SHORT_RANK_SESSION_LIMIT
            || has_control_chars(&options.session)
            || (options.offset > 0 && options.session.is_empty())
        {
            return Err(invalid("catalog.short_rank.request"));
        }
        profile
            .validate()
            .map_err(|_| invalid("catalog.short_rank.profile"))?;
        if profile.device_id.is_empty() || profile.install_id.is_empty() {
            return Err(invalid("catalog.short_rank.profile_registration"));
        }
        for id in &options.seen {
            if !short_rank_digits(id) {
                return Err(invalid("catalog.short_rank.seen_id"));
            }
        }
        let kind = match self.device_type.as_str() {
            "" | "phone" => ("phone", "0"),
            "pad" => ("pad", "1"),
            _ => return Err(invalid("catalog.device_type")),
        };
        let d = &profile.device;
        let mut pairs = vec![
            ("device_platform".to_owned(), "android".to_owned()),
            ("os".to_owned(), "android".to_owned()),
            ("ssmix".to_owned(), "a".to_owned()),
            ("_rticket".to_owned(), timestamp_ms.to_string()),
            ("cdid".to_owned(), profile.cdid.clone()),
            ("channel".to_owned(), d.channel.clone()),
            ("aid".to_owned(), "8662".to_owned()),
            ("app_name".to_owned(), "novelread".to_owned()),
            ("version_code".to_owned(), "74332".to_owned()),
            ("version_name".to_owned(), "7.4.3.32".to_owned()),
            ("manifest_version_code".to_owned(), "74332".to_owned()),
            ("update_version_code".to_owned(), "74332".to_owned()),
            ("resolution".to_owned(), d.resolution.clone()),
            ("dpi".to_owned(), d.dpi.to_string()),
            ("device_type".to_owned(), d.model.clone()),
            ("device_brand".to_owned(), d.brand.clone()),
            ("language".to_owned(), "zh".to_owned()),
            ("os_api".to_owned(), d.os_api.to_string()),
            ("os_version".to_owned(), d.os_version.clone()),
            ("ac".to_owned(), "wifi".to_owned()),
            ("host_abi".to_owned(), "arm64-v8a".to_owned()),
            ("dragon_device_type".to_owned(), kind.0.to_owned()),
            ("pv_player".to_owned(), "74332".to_owned()),
            ("compliance_status".to_owned(), "0".to_owned()),
            ("need_personal_recommend".to_owned(), "1".to_owned()),
            ("player_so_load".to_owned(), "1".to_owned()),
            ("is_android_pad_screen".to_owned(), kind.1.to_owned()),
            ("rom_version".to_owned(), d.playback_rom_version()),
            ("iid".to_owned(), profile.install_id.clone()),
            ("device_id".to_owned(), profile.device_id.clone()),
        ];
        if !profile.klink_egdi.is_empty() {
            pairs.push(("klink_egdi".to_owned(), profile.klink_egdi.clone()));
        }
        pairs.extend([
            ("cell_id".to_owned(), SHORT_RANK_CELL_ID.to_owned()),
            ("tab_type".to_owned(), "26".to_owned()),
            ("selected_items".to_owned(), options.content.clone()),
        ]);
        if !options.board.is_empty() {
            pairs.push(("sub_selected_items".to_owned(), options.board.clone()));
        }
        pairs.extend([
            ("offset".to_owned(), options.offset.to_string()),
            ("limit".to_owned(), "0".to_owned()),
            ("client_req_type".to_owned(), "2".to_owned()),
            ("client_template".to_owned(), "2".to_owned()),
            (
                "unlimited_selector_change_type".to_owned(),
                if options.offset > 0 { "2" } else { "1" }.to_owned(),
            ),
        ]);
        if !options.seen.is_empty() && options.content != SHORT_RANK_ACTORS {
            pairs.push(("filter_ids".to_owned(), options.seen.join(",")));
        }
        if !options.session.is_empty() {
            pairs.push(("session_id".to_owned(), options.session.clone()));
        }
        pairs.push(("user_is_login".to_owned(), "0".to_owned()));
        let origin = self.api_origin.trim().trim_end_matches('/');
        let parsed = parse_absolute_url(origin).ok_or_else(|| invalid("catalog.api_origin"))?;
        if parsed.scheme != "https" || parsed.path != "/" || !parsed.query.is_empty() {
            return Err(invalid("catalog.api_origin"));
        }
        let query = pairs
            .iter()
            .map(|(key, value)| format!("{}={}", encode_component(key), encode_component(value)))
            .collect::<Vec<_>>()
            .join("&");
        let url = format!("{origin}{SHORT_RANK_PATH}?{query}");
        let user_agent = format!(
            "com.phoenix.read/74332 (Linux; U; Android {}; zh_CN; {}; Build/{};tt-ok/3.12.13.20)",
            d.os_version, d.model, d.build
        );
        let mut headers = vec![
            (
                "Accept".to_owned(),
                "application/json; charset=utf-8,application/x-protobuf".to_owned(),
            ),
            ("User-Agent".to_owned(), user_agent),
            ("x-ss-req-ticket".to_owned(), timestamp_ms.to_string()),
            ("sdk-version".to_owned(), "2".to_owned()),
            ("passport-sdk-version".to_owned(), "5051452".to_owned()),
            (
                "x-vc-bdturing-sdk-version".to_owned(),
                "4.0.3.cn".to_owned(),
            ),
            ("x-xs-from-web".to_owned(), "0".to_owned()),
        ];
        if !profile.store_region.is_empty() {
            headers.push(("x-tt-store-region".to_owned(), profile.store_region.clone()));
        }
        if !profile.store_region_src.is_empty() {
            headers.push((
                "x-tt-store-region-src".to_owned(),
                profile.store_region_src.clone(),
            ));
        }
        if !profile.ttreq.is_empty() {
            headers.push(("Cookie".to_owned(), format!(
                "passport_csrf_token=; passport_csrf_token_default=; store-region={}; store-region-src={}; install_id={}; ttreq={}",
                profile.store_region, profile.store_region_src, profile.install_id, profile.ttreq
            )));
        }
        Ok(HttpRequest {
            method: "GET".to_owned(),
            url,
            headers,
            body: None,
            signed: true,
        })
    }

    pub fn parse_short_rank_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<CatalogShortRankResponse, CoreError> {
        check_response(status_code, body, "catalog.short_rank.parse")?;
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.short_rank.decode"))?;
        if !root.is_object() {
            return Err(protocol("catalog.short_rank.envelope"));
        }
        let code = short_rank_wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.short_rank.service_code"));
        }
        let data = match root.get("data") {
            None | Some(Value::Null) => None,
            Some(Value::Object(value)) => Some(value),
            _ => return Err(protocol("catalog.short_rank.data")),
        };
        let offset_value = short_rank_wire_integer(
            data.and_then(|v| v.get("next_offset")),
            "catalog.short_rank.next_offset",
        )?;
        if !(0..=SHORT_RANK_OFFSET_LIMIT as i64).contains(&offset_value) {
            return Err(protocol("catalog.short_rank.next_offset"));
        }
        let has_more = short_rank_bool(
            data.and_then(|v| v.get("has_more")),
            "catalog.short_rank.has_more",
        )?;
        let session_id = short_rank_wire_string(data.and_then(|v| v.get("session_id")))?;
        let version = short_rank_wire_string(data.and_then(|v| v.get("rank_version")))?;
        let cell_view = match data.and_then(|v| v.get("cell_view")) {
            None | Some(Value::Null) => None,
            Some(Value::Object(value)) => Some(value),
            _ => return Err(protocol("catalog.short_rank.cell_view")),
        };
        let selector = match cell_view.and_then(|v| v.get("cell_selector")) {
            None | Some(Value::Null) => None,
            Some(Value::Object(value)) => Some(value),
            _ => return Err(protocol("catalog.short_rank.cell_selector")),
        };
        let outer = match selector.and_then(|v| v.get("outer_row")) {
            None | Some(Value::Null) => None,
            Some(Value::Object(value)) => Some(value),
            _ => return Err(protocol("catalog.short_rank.selector_outer")),
        };
        let raw_selectors = short_rank_array(
            outer.and_then(|v| v.get("items")),
            SHORT_RANK_SELECTOR_LIMIT,
            "catalog.short_rank.selectors",
        )?;
        let mut contents = Vec::with_capacity(raw_selectors.len());
        let mut nested_count = 0usize;
        for raw in raw_selectors {
            let object = raw
                .as_object()
                .ok_or_else(|| protocol("catalog.short_rank.selector"))?;
            let sub = match object.get("sub_cell_selector") {
                None | Some(Value::Null) => None,
                Some(Value::Object(value)) => Some(value),
                _ => return Err(protocol("catalog.short_rank.sub_selector")),
            };
            let sub_outer = match sub.and_then(|v| v.get("outer_row")) {
                None | Some(Value::Null) => None,
                Some(Value::Object(value)) => Some(value),
                _ => return Err(protocol("catalog.short_rank.sub_selector_outer")),
            };
            let raw_boards = short_rank_array(
                sub_outer.and_then(|v| v.get("items")),
                SHORT_RANK_SELECTOR_LIMIT,
                "catalog.short_rank.boards",
            )?;
            nested_count = nested_count.saturating_add(raw_boards.len());
            if nested_count > SHORT_RANK_TOTAL_BOARD_LIMIT {
                return Err(protocol("catalog.short_rank.board_limit"));
            }
            let id = short_rank_wire_string(object.get("selector_item_id"))?;
            if id.is_empty() {
                continue;
            }
            let name = short_rank_optional_text(
                object.get("show_name"),
                "catalog.short_rank.selector_name",
            )?;
            let selected = short_rank_bool(
                object.get("is_selected"),
                "catalog.short_rank.selector_selected",
            )?;
            let mut boards = Vec::with_capacity(raw_boards.len());
            for raw_board in raw_boards {
                let board = raw_board
                    .as_object()
                    .ok_or_else(|| protocol("catalog.short_rank.board"))?;
                let board_id = short_rank_wire_string(board.get("selector_item_id"))?;
                if board_id.is_empty() {
                    continue;
                }
                boards.push(CatalogRankBoard {
                    id: board_id,
                    name: short_rank_optional_text(
                        board.get("show_name"),
                        "catalog.short_rank.board_name",
                    )?,
                    selected: short_rank_bool(
                        board.get("is_selected"),
                        "catalog.short_rank.board_selected",
                    )?,
                });
            }
            contents.push(CatalogRankContent {
                id,
                name,
                selected,
                boards,
            });
        }
        let raw_cells = short_rank_array(
            cell_view.and_then(|v| v.get("cell_data")),
            SHORT_RANK_ITEM_LIMIT,
            "catalog.short_rank.cells",
        )?;
        let mut raw_count = 0usize;
        let mut raw_details = 0usize;
        for raw_cell in &raw_cells {
            let cell = raw_cell
                .as_object()
                .ok_or_else(|| protocol("catalog.short_rank.cell"))?;
            let videos = short_rank_array(
                cell.get("video_data"),
                SHORT_RANK_ITEM_LIMIT,
                "catalog.short_rank.video_rows",
            )?;
            let actors = short_rank_array(
                cell.get("ugc_user_data"),
                SHORT_RANK_ITEM_LIMIT,
                "catalog.short_rank.actor_rows",
            )?;
            raw_count = raw_count
                .saturating_add(videos.len())
                .saturating_add(actors.len());
            if raw_count > SHORT_RANK_ITEM_LIMIT {
                return Err(protocol("catalog.short_rank.item_limit"));
            }
            for raw_actor in actors {
                let actor = raw_actor
                    .as_object()
                    .ok_or_else(|| protocol("catalog.short_rank.actor"))?;
                let details = short_rank_array(
                    actor.get("sub_title_list"),
                    SHORT_RANK_ITEM_LIMIT,
                    "catalog.short_rank.actor_details",
                )?;
                raw_details = raw_details.saturating_add(details.len());
                if raw_details > SHORT_RANK_ITEM_LIMIT {
                    return Err(protocol("catalog.short_rank.detail_limit"));
                }
            }
        }
        let mut items = Vec::with_capacity(raw_count);
        for raw_cell in raw_cells {
            let cell = raw_cell
                .as_object()
                .ok_or_else(|| protocol("catalog.short_rank.cell"))?;
            let videos = short_rank_array(
                cell.get("video_data"),
                SHORT_RANK_ITEM_LIMIT,
                "catalog.short_rank.video_rows",
            )?;
            let actors = short_rank_array(
                cell.get("ugc_user_data"),
                SHORT_RANK_ITEM_LIMIT,
                "catalog.short_rank.actor_rows",
            )?;
            for raw_video in videos {
                let video = raw_video
                    .as_object()
                    .ok_or_else(|| protocol("catalog.short_rank.video"))?;
                let series_id = short_rank_wire_string(video.get("series_id"))?;
                let title =
                    short_rank_optional_text(video.get("title"), "catalog.short_rank.title")?
                        .trim()
                        .to_owned();
                if series_id.is_empty() || title.is_empty() {
                    continue;
                }
                let episode_count = short_rank_wire_integer(
                    video.get("episode_cnt"),
                    "catalog.short_rank.episode_count",
                )?;
                if !(0..=100_000).contains(&episode_count) {
                    return Err(protocol("catalog.short_rank.episode_count"));
                }
                let score = short_rank_optional_nested_text(
                    video.get("rec_text_item"),
                    "RecommendText",
                    "catalog.short_rank.score",
                )?;
                items.push(CatalogShortRankItem {
                    position: items.len() + 1,
                    rank: parse_short_rank_recommendation(video.get("recommend_info"))?,
                    series_id,
                    title,
                    cover_url: short_rank_optional_text(
                        video.get("cover"),
                        "catalog.short_rank.cover",
                    )?,
                    episode_count,
                    promoted: score == "平台推荐",
                    score,
                    ..CatalogShortRankItem::default()
                });
            }
            for raw_actor in actors {
                let actor = raw_actor
                    .as_object()
                    .ok_or_else(|| protocol("catalog.short_rank.actor"))?;
                let user_info = match actor.get("user_info") {
                    None | Some(Value::Null) => None,
                    Some(Value::Object(value)) => Some(value),
                    _ => return Err(protocol("catalog.short_rank.actor_user_info")),
                };
                let base = match user_info.and_then(|v| v.get("base_info")) {
                    None | Some(Value::Null) => None,
                    Some(Value::Object(value)) => Some(value),
                    _ => return Err(protocol("catalog.short_rank.actor_base_info")),
                };
                let mut actor_id =
                    short_rank_wire_string(base.and_then(|v| v.get("actor_id_str")))?;
                let user_id = short_rank_wire_string(base.and_then(|v| v.get("user_id")))?;
                if actor_id.is_empty() {
                    actor_id = user_id.clone();
                }
                let name = short_rank_optional_text(
                    base.and_then(|v| v.get("user_name")),
                    "catalog.short_rank.actor_name",
                )?
                .trim()
                .to_owned();
                if actor_id.is_empty() || name.is_empty() {
                    continue;
                }
                let mut details = Vec::new();
                for raw_detail in short_rank_array(
                    actor.get("sub_title_list"),
                    SHORT_RANK_ITEM_LIMIT,
                    "catalog.short_rank.actor_details",
                )? {
                    let detail = raw_detail
                        .as_object()
                        .ok_or_else(|| protocol("catalog.short_rank.detail"))?;
                    let text = short_rank_optional_text(
                        detail.get("content"),
                        "catalog.short_rank.detail_text",
                    )?;
                    if !text.is_empty() {
                        details.push(text);
                    }
                }
                let change = match actor.get("rank_change_data") {
                    None | Some(Value::Null) => None,
                    Some(Value::Object(value)) => Some(CatalogRankChange {
                        kind: short_rank_wire_integer(
                            value.get("rank_change_type"),
                            "catalog.short_rank.change_kind",
                        )?,
                        places: short_rank_wire_integer(
                            value.get("ChangeNum"),
                            "catalog.short_rank.change_places",
                        )?,
                    }),
                    _ => return Err(protocol("catalog.short_rank.change")),
                };
                items.push(CatalogShortRankItem {
                    position: items.len() + 1,
                    score: short_rank_optional_nested_text(
                        actor.get("rec_text_item"),
                        "RecommendText",
                        "catalog.short_rank.actor_score",
                    )?,
                    actor_id,
                    user_id,
                    actor: name,
                    avatar_url: short_rank_optional_text(
                        base.and_then(|v| v.get("user_avatar")),
                        "catalog.short_rank.actor_avatar",
                    )?,
                    intro: short_rank_optional_text(
                        actor.get("intro"),
                        "catalog.short_rank.actor_intro",
                    )?,
                    details,
                    change,
                    ..CatalogShortRankItem::default()
                });
            }
        }
        let mut response = CatalogShortRankResponse {
            contents,
            items,
            next_offset: offset_value as usize,
            has_more,
            session_id,
            version,
        };
        validate_short_rank_response(&mut response)?;
        Ok(response)
    }

    pub fn build_short_rank_page(
        response: &CatalogShortRankResponse,
        options: &CatalogShortRankResolvedOptions,
    ) -> Result<CatalogShortRankPage, CoreError> {
        let mut checked = response.clone();
        validate_short_rank_response(&mut checked)?;
        if options.offset > SHORT_RANK_OFFSET_LIMIT || options.seen.len() > SHORT_RANK_SEEN_LIMIT {
            return Err(invalid("catalog.short_rank.page_options"));
        }
        let mut content = String::new();
        let mut board = String::new();
        for entry in &checked.contents {
            if entry.selected {
                content = entry.id.clone();
                if let Some(selected) = entry.boards.iter().find(|v| v.selected) {
                    board = selected.id.clone();
                }
                break;
            }
        }
        if content.is_empty() {
            content = options.content.clone();
        }
        if board.is_empty() {
            board = options.board.clone();
        }
        let mut seen_set =
            HashSet::with_capacity(options.seen.len().saturating_add(checked.items.len()));
        for id in &options.seen {
            if !short_rank_digits(id) || !seen_set.insert(id.clone()) {
                return Err(invalid("catalog.short_rank.seen_id"));
            }
        }
        let mut next_seen = options.seen.clone();
        let mut items = Vec::with_capacity(checked.items.len());
        for mut item in checked.items {
            let id = if item.series_id.is_empty() {
                item.actor_id.clone()
            } else {
                item.series_id.clone()
            };
            if !seen_set.insert(id.clone()) {
                continue;
            }
            item.position = options
                .seen
                .len()
                .saturating_add(items.len())
                .saturating_add(1);
            items.push(item);
            if !id.is_empty() {
                next_seen.push(id);
            }
        }
        let mut cursor = String::new();
        if checked.has_more {
            if checked.next_offset <= options.offset
                || items.is_empty()
                || next_seen.is_empty()
                || next_seen.len() > SHORT_RANK_SEEN_LIMIT
                || checked.session_id.is_empty()
            {
                return Err(protocol("catalog.short_rank.continuation"));
            }
            cursor = Self::encode_short_rank_cursor(&CatalogShortRankCursor {
                version: 1,
                offset: checked.next_offset,
                seen: next_seen,
                session: checked.session_id,
                content: content.clone(),
                board: board.clone(),
            })?;
        }
        Ok(CatalogShortRankPage {
            contents: checked.contents,
            content,
            board,
            version: checked.version,
            items,
            has_more: checked.has_more,
            cursor,
        })
    }

    /// Builds the ordered search GET. Time and request nonce are injected for deterministic tests.
    pub fn build_search_request(
        &self,
        profile: &DeviceProfile,
        options: &CatalogSearchOptions,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        let query = options.query.trim();
        if query.is_empty() || query.len() > 256 || has_control_chars(query) {
            return Err(invalid("catalog.search.query"));
        }
        let page_size = if options.page_size == 0 {
            20
        } else {
            options.page_size
        };
        if !(1..=50).contains(&page_size) {
            return Err(invalid("catalog.search.page_size"));
        }
        if options.cursor.len() > 1024 || has_control_chars(&options.cursor) {
            return Err(invalid("catalog.search.cursor"));
        }
        let offset = if options.cursor.is_empty() {
            0
        } else {
            options
                .cursor
                .parse::<u64>()
                .map_err(|_| invalid("catalog.search.cursor"))?
        };
        let filters = normalize_filters(options.filters.as_deref().unwrap_or_default())?;
        let mut pairs = self.device_query_pairs(profile)?;
        pairs.extend([
            ("query".to_owned(), query.to_owned()),
            ("tab_type".to_owned(), "11".to_owned()),
            ("count".to_owned(), page_size.to_string()),
            ("offset".to_owned(), offset.to_string()),
            ("use_correct".to_owned(), "true".to_owned()),
            ("bookshelf_search_plan".to_owned(), "4".to_owned()),
            ("search_source".to_owned(), "1".to_owned()),
            ("tab_name".to_owned(), "feed".to_owned()),
            ("bookstore_tab".to_owned(), "16".to_owned()),
            ("user_is_login".to_owned(), "0".to_owned()),
        ]);
        if !filters.is_empty() {
            pairs.push(("selected_items".to_owned(), filters));
        }
        self.build_get(SEARCH_PATH, pairs, profile, timestamp_ms, request_nonce)
    }

    /// Builds the structured/plain suggestion GET.
    pub fn build_search_suggestions_request(
        &self,
        profile: &DeviceProfile,
        prefix: &str,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        let prefix = prefix.trim();
        if prefix.is_empty() || prefix.len() > 128 || has_control_chars(prefix) {
            return Err(invalid("catalog.suggestions.prefix"));
        }
        let mut pairs = self.device_query_pairs(profile)?;
        pairs.extend([
            ("q".to_owned(), prefix.to_owned()),
            ("count".to_owned(), "10".to_owned()),
            ("search_source".to_owned(), "1".to_owned()),
            ("user_is_login".to_owned(), "0".to_owned()),
        ]);
        self.build_get(
            SUGGESTIONS_PATH,
            pairs,
            profile,
            timestamp_ms,
            request_nonce,
        )
    }

    /// Builds the search-box cue GET.
    pub fn build_search_cues_request(
        &self,
        profile: &DeviceProfile,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        let mut pairs = self.device_query_pairs(profile)?;
        pairs.extend([
            ("cue_type".to_owned(), "1".to_owned()),
            ("limit".to_owned(), "20".to_owned()),
            ("search_source".to_owned(), "1".to_owned()),
            ("tab_name".to_owned(), "feed".to_owned()),
            ("user_is_login".to_owned(), "0".to_owned()),
        ]);
        self.build_get(CUES_PATH, pairs, profile, timestamp_ms, request_nonce)
    }

    /// Parses the short-play search tab and its next-offset cursor.
    pub fn parse_search_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<CatalogPage, CoreError> {
        check_response(status_code, body, "catalog.search.parse")?;
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.search.decode"))?;
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.search.service_code"));
        }

        let tabs = array(root.get("search_tabs"), "catalog.search.tabs")?;
        let mut page = CatalogPage {
            items: Some(Vec::new()),
            cursor: String::new(),
            has_more: false,
        };
        for tab in tabs {
            let object = tab
                .as_object()
                .ok_or_else(|| protocol("catalog.search.tab"))?;
            if integer(object.get("tab_type"))? != Some(11) {
                continue;
            }
            page.has_more = bool_value(object.get("has_more"), "catalog.search.has_more")?;
            let next_offset = integer(object.get("next_offset"))?.unwrap_or(0);
            if next_offset > 0 {
                page.cursor = next_offset.to_string();
            }
            let rows = array(object.get("data"), "catalog.search.rows")?;
            for row in rows {
                let Some(row_object) = row.as_object() else {
                    continue;
                };
                // video_data is a single object in some server variants and an array in
                // others. object_list preserves that compatibility while filtering malformed
                // array elements instead of poisoning the full search response.
                for video in object_list(row_object.get("video_data"), "catalog.search.video_data")?
                {
                    self.append_search_video(&mut page, video)?;
                }
            }
        }
        if page.has_more && page.cursor.is_empty() {
            return Err(protocol("catalog.search.missing_cursor"));
        }
        if !page.has_more {
            page.cursor.clear();
        }
        Ok(page)
    }

    /// Prefers structured suggestions and falls back to plain strings if none are usable.
    pub fn parse_search_suggestions_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<Vec<CatalogSuggestion>, CoreError> {
        check_response(status_code, body, "catalog.suggestions.parse")?;
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.suggestions.decode"))?;
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.suggestions.service_code"));
        }
        let data = root
            .get("data")
            .and_then(Value::as_object)
            .ok_or_else(|| protocol("catalog.suggestions.data"))?;
        for key in ["query_result_v2", "suggest_result"] {
            let rows = array(data.get(key), "catalog.suggestions.rows")?;
            let mut result = Vec::new();
            for row in rows {
                let object = row
                    .as_object()
                    .ok_or_else(|| protocol("catalog.suggestions.row"))?;
                let text = object
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim();
                if text.is_empty() {
                    continue;
                }
                let raw_keyword = object
                    .get("keyword")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim();
                let keyword = if is_decimal(raw_keyword) && raw_keyword.len() <= 40 {
                    raw_keyword.to_owned()
                } else {
                    text.to_owned()
                };
                let kind = integer(object.get("word_type"))?.unwrap_or(0);
                result.push(CatalogSuggestion {
                    text: text.to_owned(),
                    keyword,
                    kind,
                });
                if result.len() > COLLECTION_LIMIT {
                    return Err(protocol("catalog.suggestions.limit"));
                }
            }
            if !result.is_empty() {
                return Ok(result);
            }
        }

        let plain = array(data.get("query_result"), "catalog.suggestions.plain")?;
        let mut result = Vec::new();
        for row in plain {
            let text = row
                .as_str()
                .ok_or_else(|| protocol("catalog.suggestions.plain_row"))?
                .trim();
            if !text.is_empty() {
                result.push(CatalogSuggestion {
                    text: text.to_owned(),
                    keyword: text.to_owned(),
                    kind: 0,
                });
            }
            if result.len() > COLLECTION_LIMIT {
                return Err(protocol("catalog.suggestions.limit"));
            }
        }
        Ok(result)
    }

    /// Returns a non-null vector of search-box prompt labels.
    pub fn parse_search_cues_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<Vec<String>, CoreError> {
        check_response(status_code, body, "catalog.cues.parse")?;
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.cues.decode"))?;
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.cues.service_code"));
        }
        array(root.get("data_v1"), "catalog.cues.rows")?
            .iter()
            .map(|row| {
                row.as_object()
                    .and_then(|object| object.get("text"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| protocol("catalog.cues.row"))
            })
            .collect()
    }

    /// Builds the signed v1.0.6 album-detail POST using the pinned v1.0.3 request profile.
    pub fn build_album_request(
        &self,
        profile: &DeviceProfile,
        album_id: &str,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        if !valid_catalog_series_id(album_id) {
            return Err(invalid("catalog.album.id"));
        }
        let pairs = self.device_query_pairs(profile)?;
        let body = serde_json::to_vec(&serde_json::json!({
            "album_id": album_id,
            "biz_param": { "video_platform": 3 },
            "need_video_detail_info": true,
            "series_ids": [],
        }))
        .map_err(|_| protocol("catalog.album.request_body"))?;
        self.build_post(
            ALBUM_PATH,
            pairs,
            profile,
            timestamp_ms,
            request_nonce,
            body,
        )
    }

    /// Parses album_data as either an object or a JSON-encoded object string.
    /// The selected series_list is preferred; video_list is used only when it
    /// is absent or null, matching the Go Core fallback contract.
    pub fn parse_album_response(
        &self,
        status_code: u16,
        body: &[u8],
        requested_id: &str,
    ) -> Result<CatalogAlbum, CoreError> {
        check_response(status_code, body, "catalog.album.parse")?;
        if !valid_catalog_series_id(requested_id) {
            return Err(invalid("catalog.album.requested_id"));
        }
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.album.decode"))?;
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.album.service_code"));
        }
        let data = root
            .get("data")
            .and_then(Value::as_object)
            .ok_or_else(|| protocol("catalog.album.data"))?;
        let album_value = match data.get("album_data") {
            Some(Value::Object(_)) => data
                .get("album_data")
                .cloned()
                .ok_or_else(|| protocol("catalog.album.album_data"))?,
            Some(Value::String(encoded)) => serde_json::from_str::<Value>(encoded.trim())
                .map_err(|_| protocol("catalog.album.album_data_decode"))?,
            _ => return Err(protocol("catalog.album.album_data")),
        };
        let object = album_value
            .as_object()
            .ok_or_else(|| protocol("catalog.album.album_data_object"))?;

        let mut id = preferred_wire_string(object.get("album_id_str"), object.get("album_id"))?;
        if id.trim().is_empty() {
            id = requested_id.to_owned();
        }
        id = id.trim().to_owned();
        if id != requested_id || !valid_catalog_series_id(&id) {
            return Err(protocol("catalog.album.id_mismatch"));
        }

        let title = strict_optional_text(object.get("album_title"), "catalog.album.title")?
            .trim()
            .to_owned();
        let description =
            strict_optional_text(object.get("album_intro"), "catalog.album.description")?
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
        let cover_url = strict_optional_text(object.get("album_cover"), "catalog.album.cover_url")?
            .trim()
            .to_owned();
        if title.len() > 512
            || description.len() > 4096
            || has_control_chars(&title)
            || has_control_chars(&description)
        {
            return Err(protocol("catalog.album.metadata"));
        }
        validate_season_cover_url(&cover_url).map_err(|_| protocol("catalog.album.cover_url"))?;

        let season_count = bounded_wire_int(
            object.get("season_cnt"),
            1_000,
            "catalog.album.season_count",
        )?;
        let season_rows_value = match object.get("series_list") {
            None | Some(Value::Null) => object.get("video_list"),
            value => value,
        };
        let season_rows = object_list_limited(season_rows_value, 100, "catalog.album.seasons")?;
        let mut seasons = Vec::with_capacity(season_rows.len());
        let mut seen = HashSet::with_capacity(season_rows.len());
        for (index, row) in season_rows.iter().enumerate() {
            let row = row
                .as_object()
                .ok_or_else(|| protocol("catalog.album.season_row"))?;
            let series_id = preferred_wire_string(row.get("series_id_str"), row.get("series_id"))?
                .trim()
                .to_owned();
            if series_id.is_empty() {
                continue;
            }
            if !valid_catalog_series_id(&series_id) {
                return Err(protocol("catalog.album.season_id"));
            }
            let season_title =
                strict_optional_text(row.get("series_title"), "catalog.album.season_title")?
                    .trim()
                    .to_owned();
            let season_cover =
                strict_optional_text(row.get("series_cover"), "catalog.album.season_cover")?
                    .trim()
                    .to_owned();
            if season_title.len() > 512 || has_control_chars(&season_title) {
                return Err(protocol("catalog.album.season_title"));
            }
            validate_season_cover_url(&season_cover)
                .map_err(|_| protocol("catalog.album.season_cover"))?;
            let season_index =
                bounded_wire_int(row.get("season_index"), 1_000, "catalog.album.season_index")?;
            let episode_count = bounded_wire_int(
                row.get("episode_cnt"),
                100_000,
                "catalog.album.episode_count",
            )?;
            let status =
                bounded_wire_int(row.get("series_status"), 255, "catalog.album.season_status")?;
            // Validate every row before de-duplicating, as Go validates each
            // row's metadata before retaining the first occurrence.
            if seen.insert(series_id.clone()) {
                seasons.push(CatalogAlbumSeason {
                    series_id,
                    title: season_title,
                    index: season_index,
                    cover_url: season_cover,
                    episode_count,
                    status,
                });
            }
            if index >= 100 {
                return Err(protocol("catalog.album.season_limit"));
            }
        }
        let season_count = if season_count == 0 {
            i64::try_from(seasons.len()).map_err(|_| protocol("catalog.album.season_count"))?
        } else {
            season_count
        };
        Ok(CatalogAlbum {
            id,
            title,
            description,
            cover_expires_at: cover_expiry(&cover_url).unwrap_or_default(),
            cover_url,
            season_count,
            seasons,
        })
    }

    /// Builds the V5 video-detail POST. This route carries _rticket only, not legacy ts.
    pub fn build_series_detail_request(
        &self,
        profile: &DeviceProfile,
        series_id: &str,
        timestamp_ms: u64,
    ) -> Result<HttpRequest, CoreError> {
        if !valid_catalog_series_id(series_id) || timestamp_ms == 0 {
            return Err(invalid("catalog.series_detail.request"));
        }
        profile
            .validate()
            .map_err(|_| invalid("catalog.series_detail.profile"))?;
        if !valid_numeric_identity(&profile.device_id)
            || !valid_numeric_identity(&profile.install_id)
        {
            return Err(invalid("catalog.series_detail.registration"));
        }
        let (device_kind, pad_flag) = match self.device_type.as_str() {
            "" | "phone" => ("phone", "0"),
            "pad" => ("pad", "1"),
            _ => return Err(invalid("catalog.series_detail.device_type")),
        };
        let device = &profile.device;
        let mut pairs = vec![
            ("device_platform".to_owned(), "android".to_owned()),
            ("os".to_owned(), "android".to_owned()),
            ("ssmix".to_owned(), "a".to_owned()),
            ("_rticket".to_owned(), timestamp_ms.to_string()),
            ("cdid".to_owned(), profile.cdid.clone()),
            ("channel".to_owned(), device.channel.clone()),
            ("aid".to_owned(), "8662".to_owned()),
            ("app_name".to_owned(), "novelread".to_owned()),
            (
                "version_code".to_owned(),
                SERIES_DETAIL_PLAYBACK_VERSION_CODE.to_owned(),
            ),
            (
                "version_name".to_owned(),
                SERIES_DETAIL_PLAYBACK_VERSION_NAME.to_owned(),
            ),
            (
                "manifest_version_code".to_owned(),
                SERIES_DETAIL_PLAYBACK_VERSION_CODE.to_owned(),
            ),
            (
                "update_version_code".to_owned(),
                SERIES_DETAIL_PLAYBACK_VERSION_CODE.to_owned(),
            ),
            ("resolution".to_owned(), device.resolution.clone()),
            ("dpi".to_owned(), device.dpi.to_string()),
            ("device_type".to_owned(), device.model.clone()),
            ("device_brand".to_owned(), device.brand.clone()),
            ("language".to_owned(), "zh".to_owned()),
            ("os_api".to_owned(), device.os_api.to_string()),
            ("os_version".to_owned(), device.os_version.clone()),
            ("ac".to_owned(), "wifi".to_owned()),
            ("host_abi".to_owned(), "arm64-v8a".to_owned()),
            ("dragon_device_type".to_owned(), device_kind.to_owned()),
            (
                "pv_player".to_owned(),
                SERIES_DETAIL_PLAYBACK_VERSION_CODE.to_owned(),
            ),
            ("compliance_status".to_owned(), "0".to_owned()),
            ("need_personal_recommend".to_owned(), "1".to_owned()),
            ("player_so_load".to_owned(), "1".to_owned()),
            ("is_android_pad_screen".to_owned(), pad_flag.to_owned()),
            ("rom_version".to_owned(), device.playback_rom_version()),
            ("iid".to_owned(), profile.install_id.clone()),
            ("device_id".to_owned(), profile.device_id.clone()),
        ];
        if !profile.klink_egdi.is_empty() {
            pairs.push(("klink_egdi".to_owned(), profile.klink_egdi.clone()));
        }
        let origin = self.api_origin.trim().trim_end_matches('/');
        let parsed = parse_absolute_url(origin)
            .ok_or_else(|| invalid("catalog.series_detail.api_origin"))?;
        if parsed.scheme != "https" || parsed.path != "/" || !parsed.query.is_empty() {
            return Err(invalid("catalog.series_detail.api_origin"));
        }
        let query = pairs
            .iter()
            .map(|(key, value)| format!("{}={}", encode_component(key), encode_component(value)))
            .collect::<Vec<_>>()
            .join("&");
        let body = serde_json::to_vec(&serde_json::json!({
            "series_id": series_id,
            "biz_param": {
                "caller_scene": "single_col",
                "detail_page_version": 0,
                "from_video_id": "",
                "need_all_video_definition": false,
                "need_mp4_align": false,
                "source": 4,
                "video_id_type": 1
            }
        }))
        .map_err(|_| protocol("catalog.series_detail.request_body"))?;
        let digest = Md5::digest(&body);
        let stub = digest
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>();
        let user_agent = format!(
            "com.phoenix.read/{SERIES_DETAIL_PLAYBACK_VERSION_CODE} (Linux; U; Android {}; zh_CN; {}; Build/{};tt-ok/3.12.13.20)",
            device.os_version, device.model, device.build
        );
        let mut headers = vec![
            (
                "Accept".to_owned(),
                "application/json; charset=utf-8,application/x-protobuf".to_owned(),
            ),
            ("User-Agent".to_owned(), user_agent),
            ("x-ss-req-ticket".to_owned(), timestamp_ms.to_string()),
            ("sdk-version".to_owned(), "2".to_owned()),
            ("passport-sdk-version".to_owned(), "5051452".to_owned()),
            (
                "x-vc-bdturing-sdk-version".to_owned(),
                "4.0.3.cn".to_owned(),
            ),
            ("x-xs-from-web".to_owned(), "0".to_owned()),
            (
                "Content-Type".to_owned(),
                "application/json; charset=utf-8".to_owned(),
            ),
            ("x-ss-stub".to_owned(), stub),
        ];
        if !profile.ttreq.is_empty() {
            headers.push((
                "Cookie".to_owned(),
                format!(
                    "passport_csrf_token=; passport_csrf_token_default=; store-region={}; store-region-src={}; install_id={}; ttreq={}",
                    profile.store_region, profile.store_region_src, profile.install_id, profile.ttreq
                ),
            ));
        }
        if !profile.store_region.is_empty() {
            headers.push(("x-tt-store-region".to_owned(), profile.store_region.clone()));
        }
        if !profile.store_region_src.is_empty() {
            headers.push((
                "x-tt-store-region-src".to_owned(),
                profile.store_region_src.clone(),
            ));
        }
        Ok(HttpRequest {
            method: "POST".to_owned(),
            url: format!("{origin}{SERIES_DETAIL_PATH}?{query}"),
            headers,
            body: Some(body),
            signed: true,
        })
    }

    /// Parses the V103 series-detail schema while preserving omitted playability.
    pub fn parse_series_detail_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<CatalogSeriesDetail, CoreError> {
        check_response(status_code, body, "catalog.series_detail.parse")?;
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.series_detail.decode"))?;
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.series_detail.service_code"));
        }
        let data = root
            .get("data")
            .and_then(Value::as_object)
            .ok_or_else(|| protocol("catalog.series_detail.data"))?;
        let video_rows = object_list_limited(
            data.get("video_data"),
            SERIES_DETAIL_VIDEO_LIMIT,
            "catalog.series_detail.video_data",
        )?;
        if video_rows.len() != 1 {
            return Err(protocol("catalog.series_detail.video_data_count"));
        }
        let video = video_rows[0]
            .as_object()
            .ok_or_else(|| protocol("catalog.series_detail.video_data_object"))?;
        let id = preferred_wire_string(video.get("series_id_str"), video.get("series_id"))?;
        if !valid_catalog_series_id(&id) {
            return Err(protocol("catalog.series_detail.series_id"));
        }
        let title = strict_optional_text(video.get("series_title"), "catalog.series_detail.title")?
            .trim()
            .to_owned();
        let intro = strict_optional_text(video.get("series_intro"), "catalog.series_detail.intro")?
            .trim()
            .to_owned();
        let cover = strict_optional_text(video.get("series_cover"), "catalog.series_detail.cover")?
            .trim()
            .to_owned();
        if title.is_empty()
            || title.len() > SERIES_DETAIL_TEXT_LIMIT
            || intro.len() > 4096
            || cover.len() > 2048
            || has_control_chars(&title)
            || has_control_chars(&intro)
            || has_control_chars(&cover)
        {
            return Err(protocol("catalog.series_detail.metadata"));
        }
        let mut episode_count = series_detail_json_int(
            video.get("episode_cnt"),
            "catalog.series_detail.episode_count",
        )?;
        if !(0..=100_000).contains(&episode_count) {
            return Err(protocol("catalog.series_detail.episode_count"));
        }
        let status =
            series_detail_json_int(video.get("series_status"), "catalog.series_detail.status")?;
        let pay_type = video
            .get("pay_info")
            .and_then(Value::as_object)
            .map(|pay| {
                series_detail_json_int(pay.get("pay_type"), "catalog.series_detail.pay_type")
            })
            .transpose()?
            .unwrap_or(0);
        let content_type = series_detail_json_int(
            video.get("content_type"),
            "catalog.series_detail.content_type",
        )?;
        let created_at_unix = series_detail_json_int(
            video.get("create_time"),
            "catalog.series_detail.create_time",
        )?;
        let is_multi_season = bool_value(
            video.get("is_multi_season"),
            "catalog.series_detail.is_multi_season",
        )?;
        let season_index = series_detail_wire_int(
            video.get("season_index"),
            0,
            1000,
            "catalog.series_detail.season_index",
        )?;
        let mut related_album_id = wire_string(video.get("related_album_id"))?;
        let mut related_novel_book_id = wire_string(video.get("related_novel_book_id"))?;
        if related_album_id == "0" {
            related_album_id.clear();
        }
        if related_novel_book_id == "0" {
            related_novel_book_id.clear();
        }
        if (!related_album_id.is_empty() && !valid_catalog_series_id(&related_album_id))
            || (!related_novel_book_id.is_empty()
                && !valid_catalog_series_id(&related_novel_book_id))
        {
            return Err(protocol("catalog.series_detail.relationship_id"));
        }
        let novel = parse_series_detail_novel(data.get("video_relate_book"))?;
        let right_text = strict_optional_text(
            video.get("episode_right_text"),
            "catalog.series_detail.right_text",
        )?
        .trim()
        .to_owned();
        if right_text.len() > SERIES_DETAIL_TEXT_LIMIT || has_control_chars(&right_text) {
            return Err(protocol("catalog.series_detail.right_text"));
        }
        let subtitles = parse_series_detail_subtitles(video.get("series_sub_title_list"))?;
        let secondary_infos = parse_series_detail_secondary(video.get("secondary_infos"))?;
        let platform = series_detail_wire_int(
            video.get("video_platform"),
            0,
            255,
            "catalog.series_detail.platform",
        )?;
        let age_gate = video
            .get("age_gate_info")
            .and_then(Value::as_object)
            .map(|age| {
                series_detail_wire_int(
                    age.get("age_gate"),
                    0,
                    255,
                    "catalog.series_detail.age_gate",
                )
            })
            .transpose()?
            .unwrap_or(0);
        let heat = series_detail_nonnegative_wire_int(
            video.get("hot_score"),
            "catalog.series_detail.heat",
        )?;
        let play_count = series_detail_nonnegative_wire_int(
            video.get("series_play_cnt"),
            "catalog.series_detail.play_count",
        )?;
        let follow_count = series_detail_flexible_nonnegative_wire_int(video.get("followed_cnt"));
        let digg_count = series_detail_nonnegative_wire_int(
            video.get("digg_cnt"),
            "catalog.series_detail.digg_count",
        )?;
        let episodes = parse_series_detail_episodes(video.get("video_list"), &id, &intro)?;
        if episode_count == 0 {
            episode_count = i64::try_from(episodes.len())
                .map_err(|_| protocol("catalog.series_detail.episode_count"))?;
        }
        Ok(CatalogSeriesDetail {
            item: CatalogItem {
                id,
                title,
                description: intro,
                cover_url: cover.clone(),
                cover_expires_at: cover_expiry(&cover).unwrap_or_default(),
                episode_count,
            },
            status,
            pay_type,
            content_type,
            created_at_unix,
            is_multi_season,
            season_index,
            related_album_id,
            related_novel_book_id,
            novel,
            right_text,
            subtitles,
            secondary_infos,
            platform,
            age_gate,
            heat,
            play_count,
            follow_count,
            digg_count,
            episodes,
        })
    }

    /// Normalizes a caller's SeriesBatch inputs before any network operation.
    /// Input is capped before trimming/deduplication; first-seen order is stable.
    /// A zero request budget selects the Go Core default of ten exchanges.
    pub fn resolve_series_batch_plan(
        &self,
        input_ids: &[String],
        request_budget: i64,
    ) -> Result<CatalogSeriesBatchPlan, CoreError> {
        if input_ids.len() > SERIES_BATCH_INPUT_LIMIT {
            return Err(invalid("catalog.series_batch.input_limit"));
        }
        let budget = match request_budget {
            0 => SERIES_BATCH_DEFAULT_REQUEST_BUDGET,
            1..=64 => request_budget as usize,
            _ => return Err(invalid("catalog.series_batch.request_budget")),
        };
        let mut ids = Vec::with_capacity(input_ids.len().min(SERIES_BATCH_UNIQUE_LIMIT));
        let mut seen = HashSet::with_capacity(input_ids.len());
        for raw in input_ids {
            let id = raw.trim();
            if !valid_catalog_series_id(id) {
                return Err(invalid("catalog.series_batch.id"));
            }
            if seen.insert(id.to_owned()) {
                ids.push(id.to_owned());
                if ids.len() > SERIES_BATCH_UNIQUE_LIMIT {
                    return Err(invalid("catalog.series_batch.unique_limit"));
                }
            }
        }
        let chunks = ids
            .chunks(SERIES_BATCH_CHUNK_LIMIT)
            .map(|chunk| chunk.to_vec())
            .collect();
        Ok(CatalogSeriesBatchPlan {
            ids,
            chunks,
            request_budget: budget,
        })
    }

    /// Builds the V5 multi_video_detail request for one chunk of at most ten
    /// distinct IDs. The query/device identity contract is shared with detail.
    pub fn build_series_batch_request(
        &self,
        profile: &DeviceProfile,
        series_ids: &[String],
        timestamp_ms: u64,
    ) -> Result<HttpRequest, CoreError> {
        if series_ids.is_empty() || series_ids.len() > SERIES_BATCH_CHUNK_LIMIT {
            return Err(invalid("catalog.series_batch.chunk_size"));
        }
        let mut seen = HashSet::with_capacity(series_ids.len());
        for id in series_ids {
            if !valid_catalog_series_id(id) || !seen.insert(id.as_str()) {
                return Err(invalid("catalog.series_batch.chunk_ids"));
            }
        }
        let first = series_ids
            .first()
            .ok_or_else(|| invalid("catalog.series_batch.chunk_size"))?;
        let mut request = self.build_series_detail_request(profile, first, timestamp_ms)?;
        let path_start = request
            .url
            .find(SERIES_DETAIL_PATH)
            .ok_or_else(|| protocol("catalog.series_batch.request_path"))?;
        let suffix_start = path_start + SERIES_DETAIL_PATH.len();
        request.url = format!(
            "{}{}{}",
            &request.url[..path_start],
            SERIES_BATCH_PATH,
            &request.url[suffix_start..]
        );
        let body = serde_json::to_vec(&serde_json::json!({
            "series_id": series_ids.join(","),
            "dr_scene": "player",
            "biz_param": {
                "detail_page_version": 0,
                "need_all_video_definition": false,
                "need_mp4_align": false,
                "source": 7,
                "use_os_player": false,
                "use_server_dns": false
            }
        }))
        .map_err(|_| protocol("catalog.series_batch.request_body"))?;
        let digest = Md5::digest(&body);
        let stub = digest
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>();
        let stub_header = request
            .headers
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case("x-ss-stub"))
            .ok_or_else(|| protocol("catalog.series_batch.stub_header"))?;
        stub_header.1 = stub;
        request.body = Some(body);
        Ok(request)
    }

    /// Parses the ID-keyed V103 multi_video_detail envelope. Duplicate data
    /// objects merge like Go encoding/json; a later data:null clears prior rows.
    pub fn parse_series_batch_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<BTreeMap<String, CatalogSeriesDetail>, CoreError> {
        check_response(status_code, body, "catalog.series_batch.parse")?;
        preflight_series_batch_response(body)?;
        let envelope: SeriesBatchEnvelope =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.series_batch.decode"))?;
        let code = wire_string(envelope.code.as_ref())?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.series_batch.service_code"));
        }
        if envelope.data.len() > SERIES_BATCH_RESPONSE_LIMIT {
            return Err(protocol("catalog.series_batch.response_limit"));
        }
        let mut result = BTreeMap::new();
        for (key, row) in envelope.data {
            if !valid_catalog_series_id(&key) {
                return Err(protocol("catalog.series_batch.response_key"));
            }
            let object = row
                .as_object()
                .ok_or_else(|| protocol("catalog.series_batch.row"))?;
            let mut row_data = serde_json::Map::new();
            row_data.insert(
                "video_data".to_owned(),
                object.get("video_data").cloned().unwrap_or(Value::Null),
            );
            row_data.insert(
                "video_relate_book".to_owned(),
                object
                    .get("video_relate_book")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            let wrapped = serde_json::json!({
                "code": 0,
                "data": Value::Object(row_data)
            });
            let encoded = serde_json::to_vec(&wrapped)
                .map_err(|_| protocol("catalog.series_batch.row_encode"))?;
            let detail = self.parse_series_detail_response(status_code, &encoded)?;
            if detail.item.id != key {
                return Err(protocol("catalog.series_batch.identity_mismatch"));
            }
            result.insert(key, detail);
        }
        Ok(result)
    }

    /// Builds the pinned v1.0.3 detail-page season-row plan request.
    pub fn build_series_seasons_request(
        &self,
        profile: &DeviceProfile,
        series_id: &str,
        session_id: &str,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        if !valid_catalog_series_id(series_id) || !valid_v4_session_uuid(session_id) {
            return Err(invalid("catalog.series_seasons.request"));
        }
        let mut pairs = self.device_query_pairs(profile)?;
        pairs.extend([
            ("book_id".to_owned(), series_id.to_owned()),
            ("from".to_owned(), "single_col_same_ip_series".to_owned()),
            ("scene".to_owned(), "10".to_owned()),
            ("session_uuid".to_owned(), session_id.to_owned()),
            ("user_is_login".to_owned(), "0".to_owned()),
            ("filter_ids".to_owned(), series_id.to_owned()),
        ]);
        self.build_get(
            SERIES_SEASONS_PATH,
            pairs,
            profile,
            timestamp_ms,
            request_nonce,
        )
    }

    /// Parses only show_type=547 cells and preserves the upstream season ordering.
    pub fn parse_series_seasons_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<Vec<CatalogAlbumSeason>, CoreError> {
        check_response(status_code, body, "catalog.series_seasons.parse")?;
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.series_seasons.decode"))?;
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.series_seasons.service_code"));
        }
        let cells = object_list_limited(
            root.get("data"),
            SERIES_SEASONS_CELL_LIMIT,
            "catalog.series_seasons.cells",
        )?;
        let mut seasons = Vec::new();
        let mut total_rows = 0usize;
        for cell in cells {
            let object = cell
                .as_object()
                .ok_or_else(|| protocol("catalog.series_seasons.cell"))?;
            let show_type_text = wire_string(object.get("show_type"))?;
            let show_type = show_type_text
                .parse::<i64>()
                .map_err(|_| protocol("catalog.series_seasons.show_type"))?;
            if show_type < 0 {
                return Err(protocol("catalog.series_seasons.show_type"));
            }
            if show_type != SERIES_SEASONS_SHOW_TYPE {
                continue;
            }
            let rows = object_list_limited(
                object.get("video_data"),
                SERIES_SEASONS_ROW_LIMIT,
                "catalog.series_seasons.rows",
            )?;
            total_rows = total_rows
                .checked_add(rows.len())
                .ok_or_else(|| protocol("catalog.series_seasons.total_rows"))?;
            if total_rows > SERIES_SEASONS_ROW_LIMIT {
                return Err(protocol("catalog.series_seasons.total_rows"));
            }
            for row in rows {
                if let Some(season) = parse_series_season_row(row)? {
                    seasons.push(season);
                }
            }
        }
        Ok(seasons)
    }

    /// Builds the v1.0.3 related-work plan request for a series detail page.
    pub fn build_series_recommendations_request(
        &self,
        profile: &DeviceProfile,
        series_id: &str,
        session_id: &str,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        if !valid_catalog_series_id(series_id) || !valid_v4_session_uuid(session_id) {
            return Err(invalid("catalog.series_recommendations.request"));
        }
        let mut pairs = self.device_query_pairs(profile)?;
        pairs.extend([
            ("book_id".to_owned(), series_id.to_owned()),
            ("from".to_owned(), "select_panel_recommend".to_owned()),
            ("scene".to_owned(), "10".to_owned()),
            ("session_uuid".to_owned(), session_id.to_owned()),
            ("user_is_login".to_owned(), "0".to_owned()),
        ]);
        self.build_get(
            SERIES_SEASONS_PATH,
            pairs,
            profile,
            timestamp_ms,
            request_nonce,
        )
    }

    /// Prefers show_type=160; anonymous devices fall back to the first non-empty cell.
    pub fn parse_series_recommendations_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<CatalogSeriesRecommendations, CoreError> {
        check_response(status_code, body, "catalog.series_recommendations.parse")?;
        let root: Value = serde_json::from_slice(body)
            .map_err(|_| protocol("catalog.series_recommendations.decode"))?;
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.series_recommendations.service_code"));
        }
        let top_session = wire_string(root.get("session_id"))?;
        if top_session.len() > 256 || has_control_chars(&top_session) {
            return Err(protocol("catalog.series_recommendations.session_id"));
        }
        let cells = object_list_limited(
            root.get("data"),
            SERIES_SEASONS_CELL_LIMIT,
            "catalog.series_recommendations.cells",
        )?;

        // Preflight both possible lists because cell_data may be used when
        // video_data exists but contains no usable rows.
        let mut aggregate_rows = 0usize;
        for cell in &cells {
            let object = cell
                .as_object()
                .ok_or_else(|| protocol("catalog.series_recommendations.cell"))?;
            for key in ["video_data", "cell_data"] {
                let rows = object_list_limited(
                    object.get(key),
                    SERIES_RECOMMENDATIONS_ROW_LIMIT,
                    "catalog.series_recommendations.rows",
                )?;
                aggregate_rows = aggregate_rows
                    .checked_add(rows.len())
                    .ok_or_else(|| protocol("catalog.series_recommendations.total_rows"))?;
                if aggregate_rows > SERIES_RECOMMENDATIONS_ROW_LIMIT {
                    return Err(protocol("catalog.series_recommendations.total_rows"));
                }
            }
        }

        let mut fallback = None;
        for cell in &cells {
            let object = cell
                .as_object()
                .ok_or_else(|| protocol("catalog.series_recommendations.cell"))?;
            let show_type_text = wire_string(object.get("show_type"))?;
            let show_type = if show_type_text.is_empty() {
                0
            } else {
                show_type_text
                    .parse::<i64>()
                    .map_err(|_| protocol("catalog.series_recommendations.show_type"))?
            };
            if show_type < 0 {
                return Err(protocol("catalog.series_recommendations.show_type"));
            }
            let cell_title = strict_optional_text(
                object.get("cell_name"),
                "catalog.series_recommendations.cell_title",
            )?
            .trim()
            .to_owned();
            if cell_title.len() > 512 || has_control_chars(&cell_title) {
                return Err(protocol("catalog.series_recommendations.cell_title"));
            }
            let cell_session = wire_string(object.get("session_id"))?;
            if cell_session.len() > 256 || has_control_chars(&cell_session) {
                return Err(protocol("catalog.series_recommendations.session_id"));
            }
            let mut items = parse_recommendation_items(
                object.get("video_data"),
                "catalog.series_recommendations.video_data",
            )?;
            if items.is_empty() {
                items = parse_recommendation_items(
                    object.get("cell_data"),
                    "catalog.series_recommendations.cell_data",
                )?;
            }
            if items.is_empty() {
                continue;
            }
            let candidate = CatalogSeriesRecommendations {
                cell_title,
                session_id: if cell_session.is_empty() {
                    top_session.clone()
                } else {
                    cell_session
                },
                items,
            };
            if show_type == SERIES_RECOMMENDATIONS_SHOW_TYPE {
                return Ok(candidate);
            }
            if fallback.is_none() {
                fallback = Some(candidate);
            }
        }
        Ok(fallback.unwrap_or_default())
    }

    /// Builds the v1.0.3 hot-search landing request.
    pub fn build_hot_search_request(
        &self,
        profile: &DeviceProfile,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        let mut pairs = self.device_query_pairs(profile)?;
        pairs.extend([
            ("user_is_login".to_owned(), "0".to_owned()),
            ("bookstore_tab".to_owned(), "16".to_owned()),
            ("bookstore_tab_type".to_owned(), "16".to_owned()),
            ("scene".to_owned(), "10".to_owned()),
            ("limit".to_owned(), "0".to_owned()),
            ("tab_name".to_owned(), "feed".to_owned()),
            ("from".to_owned(), "search_input_page".to_owned()),
            ("query_history_removed".to_owned(), "false".to_owned()),
            ("offset".to_owned(), "0".to_owned()),
            ("search_middle_page_version".to_owned(), "4".to_owned()),
            ("search_source".to_owned(), "1".to_owned()),
            ("new_search_middle_page".to_owned(), "true".to_owned()),
            ("hot_word_exchange".to_owned(), "false".to_owned()),
        ]);
        self.build_get(HOT_SEARCH_PATH, pairs, profile, timestamp_ms, request_nonce)
    }

    /// Parses the hot-search plan, including JSON-string encoded Lynx cells.
    /// Every outer, nested and aggregate collection is bounded before mapping.
    pub fn parse_hot_search_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<CatalogHotSearch, CoreError> {
        check_response(status_code, body, "catalog.hot_search.parse")?;
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.hot_search.decode"))?;
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.hot_search.service_code"));
        }
        let outer_cells = array(root.get("data"), "catalog.hot_search.outer_cells")?;
        if outer_cells.len() > HOT_OUTER_LIMIT {
            return Err(protocol("catalog.hot_search.outer_cell_limit"));
        }

        let mut result = CatalogHotSearch::default();
        let mut aggregate_cells = 0usize;
        let mut aggregate_rows = 0usize;
        let mut aggregate_topics = 0usize;
        let mut aggregate_secondary = 0usize;
        let mut aggregate_boards = 0usize;

        for outer in outer_cells {
            let outer = outer
                .as_object()
                .ok_or_else(|| protocol("catalog.hot_search.outer_cell"))?;
            let Some(raw_lynx) = outer.get("lynx_data") else {
                continue;
            };
            if raw_lynx.is_null() {
                continue;
            }
            let lynx_value = match raw_lynx {
                Value::String(encoded) => serde_json::from_str::<Value>(encoded)
                    .map_err(|_| protocol("catalog.hot_search.lynx_decode"))?,
                Value::Array(_) => raw_lynx.clone(),
                _ => return Err(protocol("catalog.hot_search.lynx_type")),
            };
            let cells = lynx_value
                .as_array()
                .ok_or_else(|| protocol("catalog.hot_search.lynx_cells"))?;
            if cells.len() > HOT_CELL_LIMIT {
                return Err(protocol("catalog.hot_search.cell_limit"));
            }
            aggregate_cells = aggregate_cells.saturating_add(cells.len());
            if aggregate_cells > HOT_AGGREGATE_LIMIT {
                return Err(protocol("catalog.hot_search.aggregate_cell_limit"));
            }

            for cell in cells {
                let cell = cell
                    .as_object()
                    .ok_or_else(|| protocol("catalog.hot_search.cell"))?;
                let rows = array(cell.get("video_data"), "catalog.hot_search.rows")?;
                if rows.len() > HOT_ROW_LIMIT {
                    return Err(protocol("catalog.hot_search.row_limit"));
                }
                aggregate_rows = aggregate_rows.saturating_add(rows.len());
                if aggregate_rows > HOT_AGGREGATE_LIMIT {
                    return Err(protocol("catalog.hot_search.aggregate_row_limit"));
                }
                let parsed_rows = parse_hot_items(rows)?;
                if result.guesses.is_empty() && !parsed_rows.is_empty() {
                    result.guesses = parsed_rows;
                }

                let boards = array(cell.get("cell_data"), "catalog.hot_search.boards")?;
                if boards.len() > HOT_BOARD_LIMIT {
                    return Err(protocol("catalog.hot_search.board_limit"));
                }
                aggregate_boards = aggregate_boards.saturating_add(boards.len());
                if aggregate_boards > HOT_BOARD_LIMIT {
                    return Err(protocol("catalog.hot_search.aggregate_board_limit"));
                }
                for raw_board in boards {
                    let board = raw_board
                        .as_object()
                        .ok_or_else(|| protocol("catalog.hot_search.board"))?;
                    let nested_boards =
                        array(board.get("cell_data"), "catalog.hot_search.nested_boards")?;
                    if !nested_boards.is_empty() {
                        return Err(protocol("catalog.hot_search.nested_boards"));
                    }
                    let rows = array(board.get("video_data"), "catalog.hot_search.board_rows")?;
                    if rows.len() > HOT_ROW_LIMIT {
                        return Err(protocol("catalog.hot_search.row_limit"));
                    }
                    aggregate_rows = aggregate_rows.saturating_add(rows.len());
                    if aggregate_rows > HOT_AGGREGATE_LIMIT {
                        return Err(protocol("catalog.hot_search.aggregate_row_limit"));
                    }
                    let items = parse_hot_items(rows)?;

                    let raw_topics = array(board.get("video_topic"), "catalog.hot_search.topics")?;
                    if raw_topics.len() > HOT_TOPIC_LIMIT {
                        return Err(protocol("catalog.hot_search.topic_limit"));
                    }
                    aggregate_topics = aggregate_topics.saturating_add(raw_topics.len());
                    if aggregate_topics > HOT_AGGREGATE_LIMIT {
                        return Err(protocol("catalog.hot_search.aggregate_topic_limit"));
                    }
                    let mut topics = Vec::with_capacity(raw_topics.len());
                    for raw_topic in raw_topics {
                        let topic = raw_topic
                            .as_object()
                            .ok_or_else(|| protocol("catalog.hot_search.topic"))?;
                        let secondary = array(
                            topic.get("secondary_info_list"),
                            "catalog.hot_search.secondary",
                        )?;
                        if secondary.len() > HOT_TOPIC_LIMIT {
                            return Err(protocol("catalog.hot_search.secondary_limit"));
                        }
                        aggregate_secondary = aggregate_secondary.saturating_add(secondary.len());
                        if aggregate_secondary > HOT_AGGREGATE_LIMIT {
                            return Err(protocol("catalog.hot_search.aggregate_secondary_limit"));
                        }
                        topics.push(parse_hot_topic(topic, secondary)?);
                    }

                    if items.is_empty() && topics.is_empty() {
                        continue;
                    }
                    let name = board
                        .get("cell_name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    if name.len() > HOT_TEXT_LIMIT || has_control_chars(&name) {
                        return Err(protocol("catalog.hot_search.board_name"));
                    }
                    result.boards.push(CatalogHotBoard {
                        name,
                        items,
                        topics,
                    });
                }
            }
        }
        Ok(result)
    }

    fn append_search_video(&self, page: &mut CatalogPage, video: &Value) -> Result<(), CoreError> {
        // Search results can mix short dramas with ads/topics/novels. A malformed
        // individual card is not a page-level protocol failure; only collection-wide
        // invariants (such as the configured item limit) still abort the page.
        let Some(object) = video.as_object() else {
            return Ok(());
        };

        // Some server variants stringify video_detail instead of returning an object.
        // Accept valid object JSON; null, empty and malformed strings are skipped safely.
        let detail_value: Option<Value> = match object.get("video_detail") {
            Some(value @ Value::Object(_)) => Some(value.clone()),
            Some(Value::String(raw)) if !raw.trim().is_empty() => {
                serde_json::from_str::<Value>(raw).ok()
            }
            _ => None,
        };
        let detail = detail_value.as_ref().and_then(Value::as_object);
        let id = match preferred_wire_string(object.get("series_id_str"), object.get("series_id")) {
            Ok(value) => value,
            Err(_) => return Ok(()),
        };

        let mut title = detail
            .and_then(|value| value.get("series_title"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if title.is_empty() {
            title = object
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned();
        }

        let has_series_signature = detail.is_some_and(|detail| {
            detail
                .get("series_title")
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
                || detail
                    .get("series_cover")
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.trim().is_empty())
                || detail
                    .get("series_intro")
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.trim().is_empty())
                || integer(detail.get("episode_cnt"))
                    .ok()
                    .flatten()
                    .is_some_and(|count| count > 0)
                || detail.get("video_list").and_then(Value::as_array).is_some()
        });

        if !id.is_empty() && !title.is_empty() && has_series_signature {
            // Require at least one recognizable series field. Collection cards with only
            // series-list metadata, ads, and topic cards fall through to nested parsing
            // or are skipped instead of being mislabeled as directly playable series.
            let Some(detail) = detail else {
                return Ok(());
            };
            let mut episode_count = integer(detail.get("episode_cnt"))
                .ok()
                .flatten()
                .unwrap_or(0);
            if episode_count == 0 {
                episode_count = detail
                    .get("video_list")
                    .and_then(Value::as_array)
                    .and_then(|episodes| i64::try_from(episodes.len()).ok())
                    .unwrap_or(0);
            }
            let cover = detail
                .get("series_cover")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let item = CatalogItem {
                id,
                title,
                description: detail
                    .get("series_intro")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
                cover_expires_at: cover_expiry(&cover).unwrap_or_default(),
                cover_url: cover,
                episode_count,
            };
            page.items.get_or_insert_with(Vec::new).push(item);
            if page.items.as_ref().map_or(0, |items| items.len()) > COLLECTION_LIMIT {
                return Err(protocol("catalog.search.items_limit"));
            }
            return Ok(());
        }

        // Some collection cards contain nested short-drama cards rather than a
        // directly playable series. Parse only valid nested entries and skip noise.
        let Some(cards) = detail
            .and_then(|value| value.get("video_detail_list"))
            .and_then(Value::as_array)
        else {
            return Ok(());
        };
        for card in cards {
            let Some(object) = card.as_object() else {
                continue;
            };
            let card_id =
                match preferred_wire_string(object.get("series_id_str"), object.get("series_id")) {
                    Ok(value) => value,
                    Err(_) => continue,
                };
            let card_title = object
                .get("series_title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim();
            if card_id.is_empty() || card_title.is_empty() {
                continue;
            }
            let cover = object
                .get("series_cover")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            page.items.get_or_insert_with(Vec::new).push(CatalogItem {
                id: card_id,
                title: card_title.to_owned(),
                description: object
                    .get("series_intro")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
                cover_expires_at: cover_expiry(&cover).unwrap_or_default(),
                cover_url: cover,
                episode_count: integer(object.get("episode_cnt"))
                    .ok()
                    .flatten()
                    .unwrap_or(0),
            });
            if page.items.as_ref().map_or(0, |items| items.len()) > COLLECTION_LIMIT {
                return Err(protocol("catalog.search.items_limit"));
            }
        }
        Ok(())
    }

    fn device_query_pairs(
        &self,
        profile: &DeviceProfile,
    ) -> Result<Vec<(String, String)>, CoreError> {
        profile.validate().map_err(|_| invalid("catalog.profile"))?;
        if !valid_numeric_identity(&profile.device_id)
            || !valid_numeric_identity(&profile.install_id)
        {
            return Err(invalid("catalog.profile.registration"));
        }
        let (kind, pad_flag) = match self.device_type.as_str() {
            "" | "phone" => ("phone", "0"),
            "pad" => ("pad", "1"),
            _ => return Err(invalid("catalog.device_type")),
        };
        let device = &profile.device;
        Ok(vec![
            ("iid".to_owned(), profile.install_id.clone()),
            ("device_id".to_owned(), profile.device_id.clone()),
            ("ac".to_owned(), "wifi".to_owned()),
            ("channel".to_owned(), device.channel.clone()),
            ("aid".to_owned(), "8662".to_owned()),
            ("app_name".to_owned(), "novelread".to_owned()),
            ("cdid".to_owned(), profile.cdid.clone()),
            ("version_code".to_owned(), "73932".to_owned()),
            ("version_name".to_owned(), "7.3.9.32".to_owned()),
            ("device_platform".to_owned(), "android".to_owned()),
            ("os".to_owned(), "android".to_owned()),
            ("ssmix".to_owned(), "a".to_owned()),
            ("device_type".to_owned(), device.model.clone()),
            ("device_brand".to_owned(), device.brand.clone()),
            ("language".to_owned(), "zh".to_owned()),
            ("os_api".to_owned(), device.os_api.to_string()),
            ("os_version".to_owned(), device.os_version.clone()),
            ("manifest_version_code".to_owned(), "73932".to_owned()),
            ("resolution".to_owned(), device.resolution.clone()),
            ("dpi".to_owned(), device.dpi.to_string()),
            ("update_version_code".to_owned(), "73932".to_owned()),
            ("host_abi".to_owned(), "arm64-v8a".to_owned()),
            ("dragon_device_type".to_owned(), kind.to_owned()),
            ("pv_player".to_owned(), "73932".to_owned()),
            ("compliance_status".to_owned(), "0".to_owned()),
            ("need_personal_recommend".to_owned(), "1".to_owned()),
            ("player_so_load".to_owned(), "1".to_owned()),
            ("is_android_pad_screen".to_owned(), pad_flag.to_owned()),
            ("openudid".to_owned(), profile.openudid.clone()),
        ])
    }

    fn build_get(
        &self,
        path: &str,
        mut pairs: Vec<(String, String)>,
        profile: &DeviceProfile,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        if timestamp_ms == 0 || request_nonce > i32::MAX as u32 {
            return Err(invalid("catalog.request.clock"));
        }
        let origin = self.api_origin.trim().trim_end_matches('/');
        let parsed = parse_absolute_url(origin).ok_or_else(|| invalid("catalog.api_origin"))?;
        if parsed.scheme != "https" || parsed.path != "/" || !parsed.query.is_empty() {
            return Err(invalid("catalog.api_origin"));
        }
        pairs.push(("ts".to_owned(), (timestamp_ms / 1000).to_string()));
        pairs.push(("_rticket".to_owned(), timestamp_ms.to_string()));
        let query = pairs
            .iter()
            .map(|(key, value)| format!("{}={}", encode_component(key), encode_component(value)))
            .collect::<Vec<_>>()
            .join("&");
        let device = &profile.device;
        let mut headers = vec![
            (
                "Accept".to_owned(),
                "application/json; charset=utf-8,application/x-protobuf".to_owned(),
            ),
            ("X-Xs-From-Web".to_owned(), "0".to_owned()),
            (
                "x-vc-bdturing-sdk-version".to_owned(),
                "3.7.2.cn".to_owned(),
            ),
            (
                "User-Agent".to_owned(),
                format!(
                    "com.phoenix.read/73932 (Linux; U; Android {}; zh_CN; {}; Build/{}; Cronet/TTNetVersion:8d40f833 2026-03-03 QuicVersion:21ac1950 2025-11-18)",
                    device.os_version, device.model, device.build
                ),
            ),
            (
                "X-Reading-Request".to_owned(),
                format!("{timestamp_ms}-{request_nonce}"),
            ),
            ("x-ss-dp".to_owned(), "8662".to_owned()),
            ("lc".to_owned(), "101".to_owned()),
        ];
        if !profile.ttreq.is_empty() {
            headers.push(("Cookie".to_owned(), format!(
                "passport_csrf_token=; passport_csrf_token_default=; store-region={}; store-region-src={}; install_id={}; ttreq={}",
                profile.store_region, profile.store_region_src, profile.install_id, profile.ttreq
            )));
        }
        Ok(HttpRequest {
            method: "GET".to_owned(),
            url: format!("{origin}{path}?{query}"),
            headers,
            body: None,
            signed: true,
        })
    }

    fn build_post(
        &self,
        path: &str,
        mut pairs: Vec<(String, String)>,
        profile: &DeviceProfile,
        timestamp_ms: u64,
        request_nonce: u32,
        body: Vec<u8>,
    ) -> Result<HttpRequest, CoreError> {
        if timestamp_ms == 0 || request_nonce > i32::MAX as u32 {
            return Err(invalid("catalog.request.clock"));
        }
        let origin = self.api_origin.trim().trim_end_matches('/');
        let parsed = parse_absolute_url(origin).ok_or_else(|| invalid("catalog.api_origin"))?;
        if parsed.scheme != "https" || parsed.path != "/" || !parsed.query.is_empty() {
            return Err(invalid("catalog.api_origin"));
        }
        pairs.push(("ts".to_owned(), (timestamp_ms / 1000).to_string()));
        pairs.push(("_rticket".to_owned(), timestamp_ms.to_string()));
        let query = pairs
            .iter()
            .map(|(key, value)| format!("{}={}", encode_component(key), encode_component(value)))
            .collect::<Vec<_>>()
            .join("&");
        let device = &profile.device;
        let digest = Md5::digest(&body);
        let stub = digest
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>();
        let mut headers = vec![
            (
                "Accept".to_owned(),
                "application/json; charset=utf-8,application/x-protobuf".to_owned(),
            ),
            ("X-Xs-From-Web".to_owned(), "0".to_owned()),
            (
                "x-vc-bdturing-sdk-version".to_owned(),
                "3.7.2.cn".to_owned(),
            ),
            (
                "User-Agent".to_owned(),
                format!(
                    "com.phoenix.read/73932 (Linux; U; Android {}; zh_CN; {}; Build/{}; Cronet/TTNetVersion:8d40f833 2026-03-03 QuicVersion:21ac1950 2025-11-18)",
                    device.os_version, device.model, device.build
                ),
            ),
            (
                "X-Reading-Request".to_owned(),
                format!("{timestamp_ms}-{request_nonce}"),
            ),
            ("x-ss-dp".to_owned(), "8662".to_owned()),
            ("lc".to_owned(), "101".to_owned()),
            (
                "Content-Type".to_owned(),
                "application/json; charset=UTF-8".to_owned(),
            ),
            ("x-ss-stub".to_owned(), stub),
        ];
        if !profile.ttreq.is_empty() {
            headers.push((
                "Cookie".to_owned(),
                format!(
                    "passport_csrf_token=; passport_csrf_token_default=; store-region={}; store-region-src={}; install_id={}; ttreq={}",
                    profile.store_region, profile.store_region_src, profile.install_id, profile.ttreq
                ),
            ));
        }
        Ok(HttpRequest {
            method: "POST".to_owned(),
            url: format!("{origin}{path}?{query}"),
            headers,
            body: Some(body),
            signed: true,
        })
    }
}

fn series_detail_json_int(value: Option<&Value>, op: &str) -> Result<i64, CoreError> {
    Ok(integer(value).map_err(|_| protocol(op))?.unwrap_or(0))
}
fn series_detail_wire_int(
    value: Option<&Value>,
    default: i64,
    maximum: i64,
    op: &str,
) -> Result<i64, CoreError> {
    let text = wire_string(value)?;
    if text.is_empty() {
        return Ok(default);
    }
    if text.starts_with('-') || !is_decimal(&text) {
        return Err(protocol(op));
    }
    let parsed = text.parse::<i64>().map_err(|_| protocol(op))?;
    if parsed > maximum {
        return Err(protocol(op));
    }
    Ok(parsed)
}
fn series_detail_nonnegative_wire_int(value: Option<&Value>, op: &str) -> Result<i64, CoreError> {
    let text = wire_string(value)?;
    if text.is_empty() {
        return Ok(0);
    }
    let parsed = text.parse::<i64>().map_err(|_| protocol(op))?;
    if parsed < 0 {
        return Err(protocol(op));
    }
    Ok(parsed)
}

/// Optional engagement metadata is less stable than identity/playability fields.
/// Invalid, missing, null, and negative followed counts are normalized to zero
/// without weakening validation of the other counters.
fn series_detail_flexible_nonnegative_wire_int(value: Option<&Value>) -> i64 {
    let parsed = match value {
        None | Some(Value::Null) => return 0,
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_u64().and_then(|n| i64::try_from(n).ok()))
            .or_else(|| {
                number.as_f64().and_then(|n| {
                    (n.is_finite()
                        && n.fract() == 0.0
                        && (0.0..9_223_372_036_854_775_808.0).contains(&n))
                    .then_some(n as i64)
                })
            }),
        Some(Value::String(text)) => text.trim().parse::<i64>().ok(),
        Some(_) => None,
    };
    parsed.filter(|n| *n >= 0).unwrap_or(0)
}
fn parse_series_detail_subtitles(value: Option<&Value>) -> Result<Vec<String>, CoreError> {
    let rows = array(value, "catalog.series_detail.subtitles")?;
    if rows.len() > SERIES_DETAIL_SUBTITLE_LIMIT {
        return Err(protocol("catalog.series_detail.subtitle_limit"));
    }
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let text = strict_optional_text(Some(row), "catalog.series_detail.subtitle")?
            .trim()
            .to_owned();
        if text.is_empty() {
            continue;
        }
        if text.len() > SERIES_DETAIL_TEXT_LIMIT || has_control_chars(&text) {
            return Err(protocol("catalog.series_detail.subtitle"));
        }
        result.push(text);
    }
    Ok(result)
}
fn parse_series_detail_secondary(
    value: Option<&Value>,
) -> Result<Vec<CatalogSecondaryInfo>, CoreError> {
    let rows = object_list_limited(
        value,
        SERIES_DETAIL_SECONDARY_LIMIT,
        "catalog.series_detail.secondary_infos",
    )?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let object = row
            .as_object()
            .ok_or_else(|| protocol("catalog.series_detail.secondary_info"))?;
        let text = strict_optional_text(
            object.get("content"),
            "catalog.series_detail.secondary_text",
        )?
        .trim()
        .to_owned();
        let schema = strict_optional_text(
            object.get("schema"),
            "catalog.series_detail.secondary_schema",
        )?
        .trim()
        .to_owned();
        if text.is_empty() {
            continue;
        }
        let raw_kind = wire_string(object.get("data_type"))?;
        if raw_kind.is_empty() || raw_kind.starts_with('-') || !is_decimal(&raw_kind) {
            return Err(protocol("catalog.series_detail.secondary_kind"));
        }
        let kind = raw_kind
            .parse::<i64>()
            .map_err(|_| protocol("catalog.series_detail.secondary_kind"))?;
        if kind > 10_000
            || text.len() > SERIES_DETAIL_TEXT_LIMIT
            || schema.len() > 2048
            || has_control_chars(&text)
            || has_control_chars(&schema)
        {
            return Err(protocol("catalog.series_detail.secondary_bounds"));
        }
        result.push(CatalogSecondaryInfo { kind, text, schema });
    }
    Ok(result)
}
fn parse_series_detail_novel(value: Option<&Value>) -> Result<Option<CatalogNovel>, CoreError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let object = value
        .as_object()
        .ok_or_else(|| protocol("catalog.series_detail.novel"))?;
    let show_rows = array(
        object.get("ShowInEpisodeIndex"),
        "catalog.series_detail.novel_show_at",
    )?;
    if show_rows.len() > SERIES_DETAIL_NOVEL_SHOW_AT_LIMIT {
        return Err(protocol("catalog.series_detail.novel_show_at_limit"));
    }
    let show_at_episode = match show_rows.first() {
        Some(row) => {
            integer(Some(row))?.ok_or_else(|| protocol("catalog.series_detail.novel_show_at"))?
        }
        None => 0,
    };
    if !(0..=100_000).contains(&show_at_episode) {
        return Err(protocol("catalog.series_detail.novel_show_at"));
    }
    let book = match object.get("book_info") {
        None | Some(Value::Null) => None,
        Some(Value::Object(book)) => Some(book),
        _ => return Err(protocol("catalog.series_detail.novel_book_info")),
    };
    let Some(book) = book else {
        return Ok(None);
    };
    let book_id = wire_string(book.get("book_id"))?;
    if book_id.is_empty() || book_id == "0" {
        return Ok(None);
    }
    if !valid_catalog_series_id(&book_id) {
        return Err(protocol("catalog.series_detail.novel_book_id"));
    }
    let title = strict_optional_text(book.get("book_name"), "catalog.series_detail.novel_title")?
        .trim()
        .to_owned();
    let short_title = strict_optional_text(
        book.get("book_short_name"),
        "catalog.series_detail.novel_short_title",
    )?
    .trim()
    .to_owned();
    let raw_status = wire_string(book.get("creation_status"))?;
    let status = if raw_status.is_empty() {
        -1
    } else {
        let number = raw_status
            .parse::<i64>()
            .map_err(|_| protocol("catalog.series_detail.novel_status"))?;
        if !(0..=255).contains(&number) {
            return Err(protocol("catalog.series_detail.novel_status"));
        }
        number
    };
    let reads = series_detail_nonnegative_wire_int(
        book.get("read_count"),
        "catalog.series_detail.novel_reads",
    )?;
    let tags_text = strict_optional_text(book.get("tags"), "catalog.series_detail.novel_tags")?
        .trim()
        .to_owned();
    if tags_text.len() > 2048 || has_control_chars(&tags_text) {
        return Err(protocol("catalog.series_detail.novel_tags"));
    }
    let mut tags = Vec::new();
    if !tags_text.is_empty() {
        for tag in tags_text.split(',') {
            let tag = tag.trim();
            if tag.is_empty() {
                continue;
            }
            if tags.len() >= 64 || tag.len() > 128 || has_control_chars(tag) {
                return Err(protocol("catalog.series_detail.novel_tag"));
            }
            tags.push(tag.to_owned());
        }
    }
    let cover_url =
        strict_optional_text(book.get("thumb_url"), "catalog.series_detail.novel_cover")?
            .trim()
            .to_owned();
    validate_season_cover_url(&cover_url)
        .map_err(|_| protocol("catalog.series_detail.novel_cover"))?;
    if title.len() > SERIES_DETAIL_TEXT_LIMIT
        || short_title.len() > SERIES_DETAIL_TEXT_LIMIT
        || has_control_chars(&title)
        || has_control_chars(&short_title)
    {
        return Err(protocol("catalog.series_detail.novel_metadata"));
    }
    Ok(Some(CatalogNovel {
        book_id,
        title,
        short_title,
        status,
        tags,
        reads,
        cover_expires_at: cover_expiry(&cover_url).unwrap_or_default(),
        cover_url,
        show_at_episode,
    }))
}
fn parse_series_detail_episodes(
    value: Option<&Value>,
    series_id: &str,
    series_intro: &str,
) -> Result<Vec<CatalogEpisode>, CoreError> {
    let rows = object_list_limited(
        value,
        SERIES_DETAIL_EPISODE_LIMIT,
        "catalog.series_detail.episodes",
    )?;
    let mut minimum = i64::MAX;
    for row in &rows {
        let object = row
            .as_object()
            .ok_or_else(|| protocol("catalog.series_detail.episode"))?;
        minimum = minimum.min(series_detail_json_int(
            object.get("vid_index"),
            "catalog.series_detail.episode_number",
        )?);
    }
    let shift = if !rows.is_empty() && minimum == 0 {
        1
    } else {
        0
    };
    let first_title = rows
        .first()
        .and_then(|row| row.get("title"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let repeated_title = rows.len() > 1
        && rows.iter().all(|row| {
            row.get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                == first_title
        });
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let object = row
            .as_object()
            .ok_or_else(|| protocol("catalog.series_detail.episode"))?;
        let id = wire_string(object.get("vid"))?;
        if id.is_empty() || id.len() > 64 || has_control_chars(&id) {
            return Err(protocol("catalog.series_detail.episode_id"));
        }
        let mut parent_id = wire_string(object.get("series_id"))?;
        if parent_id.is_empty() {
            parent_id = series_id.to_owned();
        }
        if parent_id != series_id {
            return Err(protocol("catalog.series_detail.episode_series_id"));
        }
        let number = series_detail_json_int(
            object.get("vid_index"),
            "catalog.series_detail.episode_number",
        )?
        .checked_add(shift)
        .ok_or_else(|| protocol("catalog.series_detail.episode_number"))?;
        if number < 1 {
            return Err(protocol("catalog.series_detail.episode_number"));
        }
        let raw_title =
            strict_optional_text(object.get("title"), "catalog.series_detail.episode_title")?
                .trim()
                .to_owned();
        let title = if raw_title.is_empty() || raw_title == series_intro || repeated_title {
            format!("第{number}集")
        } else {
            raw_title
        };
        if title.len() > SERIES_DETAIL_TEXT_LIMIT || has_control_chars(&title) {
            return Err(protocol("catalog.series_detail.episode_title"));
        }
        let duration = series_detail_json_int(
            object.get("duration"),
            "catalog.series_detail.episode_duration",
        )?;
        let disable = object.get("disable_play");
        let known = !matches!(disable, None | Some(Value::Null));
        let playable = match disable {
            None | Some(Value::Null) => false,
            Some(Value::Bool(disabled)) => !disabled,
            _ => return Err(protocol("catalog.series_detail.disable_play")),
        };
        let vertical = bool_value(
            object.get("vertical"),
            "catalog.series_detail.episode_vertical",
        )?;
        let is_new = bool_value(
            object.get("is_newly_update"),
            "catalog.series_detail.episode_is_new",
        )?;
        let episode_cover = strict_optional_text(
            object.get("episode_cover"),
            "catalog.series_detail.episode_cover",
        )?;
        let cover = if episode_cover.is_empty() {
            strict_optional_text(object.get("cover"), "catalog.series_detail.episode_cover")?
        } else {
            episode_cover
        };
        if cover.len() > 2048 || has_control_chars(&cover) {
            return Err(protocol("catalog.series_detail.episode_cover"));
        }
        let content_type = series_detail_json_int(
            object.get("content_type"),
            "catalog.series_detail.episode_content_type",
        )?;
        let comment_count = series_detail_nonnegative_wire_int(
            object.get("comment_count"),
            "catalog.series_detail.episode_comment_count",
        )?;
        let digg_count = series_detail_nonnegative_wire_int(
            object.get("digged_count"),
            "catalog.series_detail.episode_digg_count",
        )?;
        result.push(CatalogEpisode {
            id,
            series_id: parent_id,
            number,
            title,
            duration_seconds: duration,
            playable,
            playability_known: known,
            vertical,
            is_new,
            cover_url: cover.clone(),
            cover_expires_at: cover_expiry(&cover).unwrap_or_default(),
            content_type,
            comment_count,
            digg_count,
        });
    }
    Ok(result)
}

struct SeriesBatchPreflightState {
    ids: HashSet<String>,
    over_limit: bool,
}

struct SeriesBatchPreflightSeed<'a> {
    state: &'a mut SeriesBatchPreflightState,
}

impl<'de> DeserializeSeed<'de> for SeriesBatchPreflightSeed<'_> {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_map(SeriesBatchPreflightVisitor { state: self.state })
    }
}

struct SeriesBatchPreflightVisitor<'a> {
    state: &'a mut SeriesBatchPreflightState,
}

impl<'de> Visitor<'de> for SeriesBatchPreflightVisitor<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a series batch response object")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        while let Some(key) = map.next_key::<String>()? {
            if key == "data" {
                map.next_value_seed(SeriesBatchDataSeed {
                    state: &mut *self.state,
                })?;
            } else {
                map.next_value_seed(SeriesBatchTreeSeed { depth: 1 })?;
            }
        }
        Ok(())
    }
}

struct SeriesBatchDataSeed<'a> {
    state: &'a mut SeriesBatchPreflightState,
}

impl<'de> DeserializeSeed<'de> for SeriesBatchDataSeed<'_> {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(SeriesBatchDataVisitor { state: self.state })
    }
}

struct SeriesBatchDataVisitor<'a> {
    state: &'a mut SeriesBatchPreflightState,
}

impl<'de> Visitor<'de> for SeriesBatchDataVisitor<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a null or object-valued series batch data field")
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        self.state.ids.clear();
        self.state.over_limit = false;
        Ok(())
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        while let Some(id) = map.next_key::<String>()? {
            if !self.state.ids.contains(&id) {
                if self.state.ids.len() == SERIES_BATCH_RESPONSE_LIMIT {
                    self.state.over_limit = true;
                } else {
                    self.state.ids.insert(id);
                }
            }
            map.next_value_seed(SeriesBatchTreeSeed { depth: 1 })?;
        }
        Ok(())
    }
}

struct SeriesBatchTreeSeed {
    /// Current value depth; a row object starts at depth one, matching Go's
    /// preflight skip routine. The envelope and data map are not nested values.
    depth: usize,
}

impl<'de> DeserializeSeed<'de> for SeriesBatchTreeSeed {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(SeriesBatchTreeVisitor { depth: self.depth })
    }
}

struct SeriesBatchTreeVisitor {
    depth: usize,
}

impl<'de> Visitor<'de> for SeriesBatchTreeVisitor {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value within the series batch depth limit")
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(())
    }

    fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(())
    }

    fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(())
    }

    fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(())
    }

    fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(())
    }

    fn visit_str<E>(self, _value: &str) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(())
    }

    fn visit_string<E>(self, _value: String) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(())
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        if self.depth > SERIES_BATCH_JSON_DEPTH_LIMIT {
            return Err(<A::Error as serde::de::Error>::custom(
                "series batch JSON nesting exceeds its limit",
            ));
        }
        let depth = self.depth + 1;
        while sequence
            .next_element_seed(SeriesBatchTreeSeed { depth })?
            .is_some()
        {}
        Ok(())
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        if self.depth > SERIES_BATCH_JSON_DEPTH_LIMIT {
            return Err(<A::Error as serde::de::Error>::custom(
                "series batch JSON nesting exceeds its limit",
            ));
        }
        let depth = self.depth + 1;
        while map.next_key::<IgnoredAny>()?.is_some() {
            map.next_value_seed(SeriesBatchTreeSeed { depth })?;
        }
        Ok(())
    }
}

fn preflight_series_batch_response(body: &[u8]) -> Result<(), CoreError> {
    let mut deserializer = serde_json::Deserializer::from_slice(body);
    let mut state = SeriesBatchPreflightState {
        ids: HashSet::with_capacity(SERIES_BATCH_RESPONSE_LIMIT),
        over_limit: false,
    };
    SeriesBatchPreflightSeed { state: &mut state }
        .deserialize(&mut deserializer)
        .map_err(|_| protocol("catalog.series_batch.preflight"))?;
    deserializer
        .end()
        .map_err(|_| protocol("catalog.series_batch.trailing_data"))?;
    if state.over_limit {
        return Err(protocol("catalog.series_batch.response_limit"));
    }
    Ok(())
}

#[derive(Default)]
struct SeriesBatchEnvelope {
    code: Option<Value>,
    data: BTreeMap<String, Value>,
}

impl<'de> Deserialize<'de> for SeriesBatchEnvelope {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct EnvelopeVisitor;

        impl<'de> Visitor<'de> for EnvelopeVisitor {
            type Value = SeriesBatchEnvelope;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a series batch response envelope")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut envelope = SeriesBatchEnvelope::default();
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "code" => {
                            envelope.code = map.next_value::<Option<Value>>()?;
                        }
                        "data" => match map.next_value::<Option<BTreeMap<String, Value>>>()? {
                            Some(rows) => envelope.data.extend(rows),
                            None => envelope.data.clear(),
                        },
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(envelope)
            }
        }

        deserializer.deserialize_map(EnvelopeVisitor)
    }
}

fn valid_catalog_series_id(value: &str) -> bool {
    (4..=25).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn valid_v4_session_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36
        || [8, 13, 18, 23].iter().any(|index| bytes[*index] != b'-')
        || bytes.get(14) != Some(&b'4')
        || !matches!(bytes.get(19), Some(b'8' | b'9' | b'a' | b'b' | b'A' | b'B'))
    {
        return false;
    }
    bytes
        .iter()
        .enumerate()
        .all(|(index, byte)| [8, 13, 18, 23].contains(&index) || byte.is_ascii_hexdigit())
}

fn object_list_limited<'a>(
    value: Option<&'a Value>,
    limit: usize,
    op: &str,
) -> Result<Vec<&'a Value>, CoreError> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Object(_)) => Ok(vec![value.ok_or_else(|| protocol(op))?]),
        Some(Value::Array(rows)) if rows.len() <= limit => {
            if rows.iter().any(|row| !row.is_object()) {
                return Err(protocol(op));
            }
            Ok(rows.iter().collect())
        }
        Some(Value::Array(_)) => Err(protocol(op)),
        _ => Err(protocol(op)),
    }
}

fn strict_optional_text(value: Option<&Value>, op: &str) -> Result<String, CoreError> {
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => Ok(text.clone()),
        _ => Err(protocol(op)),
    }
}

fn preferred_text(
    primary: Option<&Value>,
    secondary: Option<&Value>,
    op: &str,
) -> Result<String, CoreError> {
    let first = strict_optional_text(primary, op)?;
    if !first.is_empty() {
        return Ok(first);
    }
    strict_optional_text(secondary, op)
}

fn validate_season_cover_url(value: &str) -> Result<(), CoreError> {
    if value.is_empty() {
        return Ok(());
    }
    if value.len() > 2048 || has_control_chars(value) {
        return Err(protocol("catalog.series_seasons.cover_url"));
    }
    let parsed =
        parse_absolute_url(value).ok_or_else(|| protocol("catalog.series_seasons.cover_url"))?;
    if parsed.scheme != "http" && parsed.scheme != "https" {
        return Err(protocol("catalog.series_seasons.cover_url"));
    }
    Ok(())
}

fn bounded_wire_int(value: Option<&Value>, maximum: i64, op: &str) -> Result<i64, CoreError> {
    let text = wire_string(value)?;
    if text.is_empty() {
        return Ok(0);
    }
    if !is_decimal(&text) {
        return Err(protocol(op));
    }
    let parsed = text.parse::<i64>().map_err(|_| protocol(op))?;
    if parsed > maximum {
        return Err(protocol(op));
    }
    Ok(parsed)
}

fn parse_series_season_row(value: &Value) -> Result<Option<CatalogAlbumSeason>, CoreError> {
    let object = value
        .as_object()
        .ok_or_else(|| protocol("catalog.series_seasons.row"))?;
    let series_id = preferred_wire_string(object.get("series_id_str"), object.get("series_id"))?;
    if series_id.is_empty() {
        return Ok(None);
    }
    if !valid_catalog_series_id(&series_id) {
        return Err(protocol("catalog.series_seasons.series_id"));
    }
    let title = preferred_text(
        object.get("title"),
        object.get("series_title"),
        "catalog.series_seasons.title",
    )?
    .trim()
    .to_owned();
    if title.len() > 512 || has_control_chars(&title) {
        return Err(protocol("catalog.series_seasons.title"));
    }
    let cover_url = preferred_text(
        object.get("cover"),
        object.get("series_cover"),
        "catalog.series_seasons.cover_url",
    )?
    .trim()
    .to_owned();
    validate_season_cover_url(&cover_url)?;
    let episode_count = bounded_wire_int(
        object.get("episode_cnt"),
        100_000,
        "catalog.series_seasons.episode_count",
    )?;
    let index = bounded_wire_int(
        object.get("season_index"),
        1_000,
        "catalog.series_seasons.index",
    )?;
    let status = bounded_wire_int(
        object.get("series_status"),
        255,
        "catalog.series_seasons.status",
    )?;
    Ok(Some(CatalogAlbumSeason {
        series_id,
        title,
        index,
        cover_url,
        episode_count,
        status,
    }))
}

fn parse_recommendation_items(
    value: Option<&Value>,
    op: &str,
) -> Result<Vec<CatalogItem>, CoreError> {
    let rows = object_list_limited(value, SERIES_RECOMMENDATIONS_ROW_LIMIT, op)?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let object = row
            .as_object()
            .ok_or_else(|| protocol("catalog.series_recommendations.row"))?;
        let mut id = preferred_wire_string(object.get("series_id_str"), object.get("series_id"))?;
        if id.is_empty() {
            id = wire_string(object.get("vid"))?;
        }
        let title = preferred_text(
            object.get("series_title"),
            object.get("title"),
            "catalog.series_recommendations.title",
        )?
        .trim()
        .to_owned();
        if id.is_empty() || title.is_empty() {
            continue;
        }
        if !valid_catalog_series_id(&id) || title.len() > 512 || has_control_chars(&title) {
            return Err(protocol("catalog.series_recommendations.identity"));
        }
        let description = strict_optional_text(
            object.get("series_intro"),
            "catalog.series_recommendations.description",
        )?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
        if description.len() > 4096 || has_control_chars(&description) {
            return Err(protocol("catalog.series_recommendations.description"));
        }
        let cover_url = preferred_text(
            object.get("series_cover"),
            object.get("cover"),
            "catalog.series_recommendations.cover_url",
        )?
        .trim()
        .to_owned();
        validate_season_cover_url(&cover_url)?;
        let episode_count = bounded_wire_int(
            object.get("episode_cnt"),
            100_000,
            "catalog.series_recommendations.episode_count",
        )?;
        items.push(CatalogItem {
            id,
            title,
            description,
            cover_expires_at: cover_expiry(&cover_url).unwrap_or_default(),
            cover_url,
            episode_count,
        });
    }
    Ok(items)
}

const HOT_OUTER_LIMIT: usize = 20;
const HOT_CELL_LIMIT: usize = 20;
const HOT_ROW_LIMIT: usize = 20;
const HOT_BOARD_LIMIT: usize = 20;
const HOT_TOPIC_LIMIT: usize = 20;
const HOT_TEXT_LIMIT: usize = 256;
const HOT_COVER_LIMIT: usize = 2048;
const HOT_AGGREGATE_LIMIT: usize = 400;

fn parse_hot_items(rows: &[Value]) -> Result<Vec<CatalogHotItem>, CoreError> {
    if rows.len() > HOT_ROW_LIMIT {
        return Err(protocol("catalog.hot_search.row_limit"));
    }
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let row = row
            .as_object()
            .ok_or_else(|| protocol("catalog.hot_search.row"))?;
        let series_id = wire_string(row.get("series_id"))?;
        if series_id.is_empty() || series_id == "0" {
            continue;
        }
        let title = row
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if series_id.len() > 128
            || has_control_chars(&series_id)
            || title.is_empty()
            || title.len() > HOT_TEXT_LIMIT
            || has_control_chars(&title)
        {
            return Err(protocol("catalog.hot_search.row_identity"));
        }
        let cover = row
            .get("cover")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if cover.len() > HOT_COVER_LIMIT || has_control_chars(&cover) {
            return Err(protocol("catalog.hot_search.cover"));
        }
        if !cover.is_empty() {
            let parsed = parse_absolute_url(&cover)
                .ok_or_else(|| protocol("catalog.hot_search.cover_url"))?;
            if parsed.scheme != "http" && parsed.scheme != "https" {
                return Err(protocol("catalog.hot_search.cover_url"));
            }
        }
        let episode_count = hot_wire_integer(row.get("episode_cnt"))?;
        let content_type = hot_wire_integer(row.get("content_type"))?;
        if !(0..=100_000).contains(&episode_count) || !(0..=10_000).contains(&content_type) {
            return Err(protocol("catalog.hot_search.numeric_bounds"));
        }
        let tag = row
            .get("tag_info")
            .and_then(Value::as_object)
            .and_then(|info| info.get("text"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let search_score = row
            .get("card_tips")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let heat = row
            .get("rec_text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        for text in [&tag, &search_score, &heat] {
            if text.len() > HOT_TEXT_LIMIT || has_control_chars(text) {
                return Err(protocol("catalog.hot_search.display_text"));
            }
        }
        result.push(CatalogHotItem {
            position: result.len() + 1,
            series_id,
            title,
            cover_url: cover,
            episode_count,
            content_type,
            search_score,
            heat,
            tag,
        });
    }
    Ok(result)
}

fn parse_hot_topic(
    topic: &serde_json::Map<String, Value>,
    secondary: &[Value],
) -> Result<CatalogHotTopic, CoreError> {
    let id = wire_string(topic.get("topic_id"))?;
    let title = topic
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    if id.len() > HOT_TEXT_LIMIT
        || title.len() > HOT_TEXT_LIMIT
        || has_control_chars(&id)
        || has_control_chars(&title)
    {
        return Err(protocol("catalog.hot_search.topic_text"));
    }
    if id.is_empty() && title.is_empty() {
        return Ok(CatalogHotTopic::default());
    }
    let url = topic.get("url").and_then(Value::as_str).unwrap_or_default();
    let query = hot_query_parameter(url, "directQueryWord").unwrap_or_default();
    if query.len() > HOT_TEXT_LIMIT || has_control_chars(&query) {
        return Err(protocol("catalog.hot_search.topic_query"));
    }
    let heat = secondary
        .first()
        .and_then(Value::as_object)
        .and_then(|info| info.get("content"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if heat.len() > HOT_TEXT_LIMIT || has_control_chars(&heat) {
        return Err(protocol("catalog.hot_search.topic_heat"));
    }
    Ok(CatalogHotTopic {
        id,
        title,
        query,
        heat,
    })
}

fn hot_wire_integer(value: Option<&Value>) -> Result<i64, CoreError> {
    match value {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Number(number)) => number
            .as_i64()
            .ok_or_else(|| protocol("catalog.hot_search.integer")),
        Some(Value::String(text)) if text.is_empty() => Ok(0),
        Some(Value::String(text)) => text
            .parse::<i64>()
            .map_err(|_| protocol("catalog.hot_search.integer")),
        _ => Err(protocol("catalog.hot_search.integer")),
    }
}

fn hot_query_parameter(url: &str, key: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if name == key {
            return hot_percent_decode(value);
        }
    }
    None
}

fn hot_percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let high = hot_hex_nibble(bytes[index + 1])?;
                let low = hot_hex_nibble(bytes[index + 2])?;
                decoded.push((high << 4) | low);
                index += 3;
            }
            b'%' => return None,
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).ok()
}

fn hot_hex_nibble(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

fn normalize_filters(filters: &[String]) -> Result<String, CoreError> {
    if filters.len() > FILTER_LIMIT {
        return Err(invalid("catalog.search.filters"));
    }
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    for filter in filters {
        if !SEARCH_FILTERS.contains(&filter.as_str()) {
            return Err(invalid("catalog.search.filter"));
        }
        if seen.insert(filter.as_str()) {
            selected.push(filter.as_str());
        }
    }
    Ok(selected.join(","))
}

impl V103CatalogProtocol {
    /// Builds the signed v1.0.3 release-calendar GET using decoded paging state.
    /// The runtime owns cursor decoding/encoding; the wire adapter receives only
    /// a bounded date, offset and session.
    pub fn build_new_releases_request(
        &self,
        profile: &DeviceProfile,
        date: &str,
        offset: usize,
        session: &str,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        if (!date.is_empty() && !valid_catalog_date(date))
            || offset > NEW_RELEASES_OFFSET_LIMIT
            || session.len() > NEW_RELEASES_SESSION_LIMIT
            || has_control_chars(session)
            || (offset > 0 && (date.is_empty() || session.is_empty()))
            || (offset == 0 && !session.is_empty())
        {
            return Err(invalid("catalog.new_releases.paging"));
        }

        let mut pairs = self.device_query_pairs(profile)?;
        pairs.extend([
            ("order_experiment".to_owned(), "descend".to_owned()),
            ("offset".to_owned(), offset.to_string()),
        ]);
        if !date.is_empty() {
            pairs.push(("target_date".to_owned(), date.to_owned()));
        }
        pairs.extend([
            ("active_panel".to_owned(), "5".to_owned()),
            ("session_id".to_owned(), session.to_owned()),
            ("version".to_owned(), "0".to_owned()),
            ("gender_type".to_owned(), "2".to_owned()),
            ("tab_type".to_owned(), "5".to_owned()),
            ("filter_type".to_owned(), "gender".to_owned()),
            ("subscribe_list_opt".to_owned(), "0".to_owned()),
            ("tab_style".to_owned(), "2".to_owned()),
            ("need_calendar_schema".to_owned(), "true".to_owned()),
            ("user_is_login".to_owned(), "0".to_owned()),
        ]);
        self.build_get(
            NEW_RELEASES_PATH,
            pairs,
            profile,
            timestamp_ms,
            request_nonce,
        )
    }

    /// Parses a release-calendar response. The returned offset and session are
    /// deliberately separate from the page so the host runtime can construct
    /// the same date-bound opaque cursor as Go Core.
    pub fn parse_new_releases_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<(CatalogNewReleasesPage, usize, String), CoreError> {
        check_response(status_code, body, "catalog.new_releases.parse")?;
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.new_releases.decode"))?;
        if !root.is_object() {
            return Err(protocol("catalog.new_releases.envelope"));
        }
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.new_releases.service_code"));
        }
        let data = match root.get("data") {
            None | Some(Value::Null) => None,
            Some(Value::Object(object)) => Some(object),
            _ => return Err(protocol("catalog.new_releases.data")),
        };
        let calendar = match data.and_then(|object| object.get("calendar_schema")) {
            None | Some(Value::Null) => None,
            Some(Value::Object(object)) => Some(object),
            _ => return Err(protocol("catalog.new_releases.calendar")),
        };
        let raw_items = release_calendar_array(
            data.and_then(|object| object.get("subscribe_items")),
            NEW_RELEASES_ITEM_LIMIT,
            "catalog.new_releases.items",
        )?;
        let raw_dates = release_calendar_array(
            calendar.and_then(|object| object.get("date_list")),
            NEW_RELEASES_DAY_LIMIT,
            "catalog.new_releases.dates",
        )?;
        let default_date = strict_optional_text(
            calendar.and_then(|object| object.get("default_date")),
            "catalog.new_releases.default_date",
        )?;
        if !default_date.is_empty() && !valid_catalog_date(&default_date) {
            return Err(protocol("catalog.new_releases.default_date"));
        }

        let mut dates = Vec::with_capacity(raw_dates.len());
        for value in raw_dates {
            dates.push(
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| protocol("catalog.new_releases.date"))?,
            );
        }
        for date in &dates {
            if !valid_catalog_date(date) {
                return Err(protocol("catalog.new_releases.date"));
            }
        }

        let next_offset_value = release_calendar_integer(
            data.and_then(|object| object.get("next_offset")),
            "catalog.new_releases.next_offset",
        )?;
        if !(0..=NEW_RELEASES_OFFSET_LIMIT as i64).contains(&next_offset_value) {
            return Err(protocol("catalog.new_releases.next_offset"));
        }
        let session = wire_string(data.and_then(|object| object.get("session_id")))?;
        if session.len() > NEW_RELEASES_SESSION_LIMIT || has_control_chars(&session) {
            return Err(protocol("catalog.new_releases.session"));
        }
        let has_more = bool_value(
            data.and_then(|object| object.get("has_more")),
            "catalog.new_releases.has_more",
        )?;

        let mut items = Vec::with_capacity(raw_items.len());
        for value in raw_items {
            let item = value
                .as_object()
                .ok_or_else(|| protocol("catalog.new_releases.item"))?;
            let online = bool_value(item.get("is_online"), "catalog.new_releases.online")?;
            let outer_name = strict_optional_text(item.get("name"), "catalog.new_releases.name")?;
            let outer_description =
                strict_optional_text(item.get("item_desc"), "catalog.new_releases.description")?;
            let outer_cover =
                strict_optional_text(item.get("cover"), "catalog.new_releases.cover")?;
            let expected_text = strict_optional_text(
                item.get("expected_rec_text"),
                "catalog.new_releases.expected_text",
            )?;
            let note = strict_optional_text(item.get("sub_info"), "catalog.new_releases.note")?;
            let nested = match item.get("subscribe_data") {
                None | Some(Value::Null) => None,
                Some(Value::Object(object)) => Some(object),
                _ => return Err(protocol("catalog.new_releases.subscribe_data")),
            };

            let (series_id, title, description, cover, episode_count) = if let Some(row) = nested {
                (
                    wire_string(row.get("series_id"))?,
                    strict_optional_text(row.get("title"), "catalog.new_releases.series_title")?,
                    strict_optional_text(
                        row.get("video_desc"),
                        "catalog.new_releases.series_description",
                    )?,
                    strict_optional_text(row.get("cover"), "catalog.new_releases.series_cover")?,
                    release_calendar_integer(
                        row.get("episode_cnt"),
                        "catalog.new_releases.episode_count",
                    )?,
                )
            } else {
                (
                    wire_string(item.get("item_id"))?,
                    outer_name,
                    outer_description,
                    outer_cover,
                    0,
                )
            };

            let series_id = series_id.trim().to_owned();
            let title = title.trim().to_owned();
            if series_id.is_empty() || series_id == "0" || title.is_empty() {
                continue;
            }
            if !valid_catalog_series_id(&series_id) || !(0..=100_000).contains(&episode_count) {
                return Err(protocol("catalog.new_releases.item_identity"));
            }

            let mut publish_seconds = release_calendar_integer(
                item.get("schedule_publish_time"),
                "catalog.new_releases.schedule_time",
            )?;
            if publish_seconds == 0 {
                publish_seconds = release_calendar_integer(
                    item.get("expected_publish_time"),
                    "catalog.new_releases.expected_time",
                )?;
            }
            if !(0..=NEW_RELEASES_TIMESTAMP_LIMIT).contains(&publish_seconds) {
                return Err(protocol("catalog.new_releases.publish_time"));
            }

            let raw_categories = release_calendar_array(
                item.get("categories"),
                NEW_RELEASES_CATEGORY_LIMIT,
                "catalog.new_releases.categories",
            )?;
            let mut categories = Vec::with_capacity(raw_categories.len());
            for category in raw_categories {
                categories.push(
                    category
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| protocol("catalog.new_releases.category"))?,
                );
            }
            let raw_tags =
                release_calendar_array(item.get("rec_tags"), 20, "catalog.new_releases.rec_tags")?;
            let mut first_tag = String::new();
            for (index, tag) in raw_tags.iter().enumerate() {
                let object = tag
                    .as_object()
                    .ok_or_else(|| protocol("catalog.new_releases.rec_tag"))?;
                let content = strict_optional_text(
                    object.get("content"),
                    "catalog.new_releases.rec_tag_content",
                )?;
                if index == 0 {
                    first_tag = content;
                }
            }

            let heat = if online { first_tag } else { expected_text };
            let cover_expires_at = cover_expiry(&cover).unwrap_or_default();
            let publish_at = if publish_seconds > 0 {
                go_time_from_unix(publish_seconds)?
            } else {
                GoTime::default()
            };
            let mut entry = CatalogNewRelease {
                series_id,
                title,
                description,
                cover_url: cover,
                cover_expires_at,
                episode_count,
                online,
                publish_at,
                categories,
                heat,
                note,
            };
            validate_new_release_entry(&mut entry)?;
            items.push(entry);
        }

        let page = CatalogNewReleasesPage {
            date: default_date,
            dates,
            items,
            has_more,
            cursor: String::new(),
        };
        Ok((page, next_offset_value as usize, session))
    }

    /// Encodes Go Core's nr1 date-bound continuation cursor.
    pub fn encode_new_releases_cursor(
        offset: usize,
        session: &str,
        date: &str,
    ) -> Result<String, CoreError> {
        if offset == 0
            || offset > NEW_RELEASES_OFFSET_LIMIT
            || session.is_empty()
            || session.len() > NEW_RELEASES_SESSION_LIMIT
            || has_control_chars(session)
            || !valid_catalog_date(date)
        {
            return Err(invalid("catalog.new_releases.cursor"));
        }
        let payload = NewReleasesCursor {
            version: 1,
            offset,
            session: session.to_owned(),
            date: date.to_owned(),
        };
        let bytes = serde_json::to_vec(&payload)
            .map_err(|_| protocol("catalog.new_releases.cursor_encode"))?;
        let token = format!("nr1.{}", encode_url_safe_base64(&bytes));
        if token.len() > NEW_RELEASES_CURSOR_LIMIT {
            return Err(invalid("catalog.new_releases.cursor_size"));
        }
        Ok(token)
    }

    /// Decodes an opaque nr1 cursor into (date, offset, session) for the runtime.
    pub fn decode_new_releases_cursor(
        token: &str,
    ) -> Result<Option<(String, usize, String)>, CoreError> {
        if token.is_empty() {
            return Ok(None);
        }
        let payload = token
            .strip_prefix("nr1.")
            .filter(|_| token.len() <= NEW_RELEASES_CURSOR_LIMIT)
            .ok_or_else(|| invalid("catalog.new_releases.cursor"))?;
        let bytes = decode_url_safe_base64(payload)
            .ok_or_else(|| invalid("catalog.new_releases.cursor"))?;
        let cursor: NewReleasesCursor =
            serde_json::from_slice(&bytes).map_err(|_| invalid("catalog.new_releases.cursor"))?;
        if cursor.version != 1
            || cursor.offset == 0
            || cursor.offset > NEW_RELEASES_OFFSET_LIMIT
            || cursor.session.is_empty()
            || cursor.session.len() > NEW_RELEASES_SESSION_LIMIT
            || has_control_chars(&cursor.session)
            || !valid_catalog_date(&cursor.date)
        {
            return Err(invalid("catalog.new_releases.cursor"));
        }
        Ok(Some((cursor.date, cursor.offset, cursor.session)))
    }
}

fn release_calendar_array<'a>(
    value: Option<&'a Value>,
    limit: usize,
    op: &str,
) -> Result<&'a [Value], CoreError> {
    match value {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(rows)) if rows.len() <= limit => Ok(rows),
        _ => Err(protocol(op)),
    }
}

fn release_calendar_integer(value: Option<&Value>, op: &str) -> Result<i64, CoreError> {
    let text = wire_string(value)?;
    if text.is_empty() {
        return Ok(0);
    }
    text.parse::<i64>().map_err(|_| protocol(op))
}

fn valid_catalog_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 8 || !bytes.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let Ok(year) = value[0..4].parse::<u32>() else {
        return false;
    };
    let Ok(month) = value[4..6].parse::<u32>() else {
        return false;
    };
    let Ok(day) = value[6..8].parse::<u32>() else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days_in_month).contains(&day)
}

fn validate_new_release_entry(entry: &mut CatalogNewRelease) -> Result<(), CoreError> {
    entry.series_id = entry.series_id.trim().to_owned();
    entry.title = entry.title.trim().to_owned();
    if !valid_catalog_series_id(&entry.series_id)
        || entry.series_id == "0"
        || entry.title.is_empty()
        || entry.title.len() > NEW_RELEASES_TEXT_LIMIT
        || has_control_chars(&entry.title)
        || entry.description.len() > 2048
        || has_control_chars(&entry.description)
        || entry.heat.len() > NEW_RELEASES_TEXT_LIMIT
        || has_control_chars(&entry.heat)
        || entry.note.len() > NEW_RELEASES_TEXT_LIMIT
        || has_control_chars(&entry.note)
        || entry.episode_count < 0
        || entry.episode_count > 100_000
        || entry.categories.len() > NEW_RELEASES_CATEGORY_LIMIT
    {
        return Err(protocol("catalog.new_releases.item_fields"));
    }
    if !entry.cover_url.is_empty()
        && (entry.cover_url.len() > 2048
            || has_control_chars(&entry.cover_url)
            || parse_absolute_url(&entry.cover_url).is_none())
    {
        return Err(protocol("catalog.new_releases.cover_url"));
    }
    for category in &mut entry.categories {
        let trimmed = category.trim();
        if trimmed.is_empty() || trimmed.len() > 128 || has_control_chars(trimmed) {
            return Err(protocol("catalog.new_releases.category"));
        }
        *category = trimmed.to_owned();
    }
    Ok(())
}

fn go_time_from_unix(seconds: i64) -> Result<GoTime, CoreError> {
    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = day_seconds / 3_600;
    let minute = (day_seconds % 3_600) / 60;
    let second = day_seconds % 60;
    GoTime::parse(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
    ))
    .map_err(|_| protocol("catalog.new_releases.timestamp"))
}

fn encode_url_safe_base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut output = String::with_capacity(input.len().saturating_mul(4).div_ceil(3));
    for chunk in input.chunks(3) {
        match chunk {
            [first, second, third] => {
                output.push(char::from(ALPHABET[usize::from(first >> 2)]));
                output.push(char::from(
                    ALPHABET[usize::from(((first & 0x03) << 4) | (second >> 4))],
                ));
                output.push(char::from(
                    ALPHABET[usize::from(((second & 0x0f) << 2) | (third >> 6))],
                ));
                output.push(char::from(ALPHABET[usize::from(third & 0x3f)]));
            }
            [first, second] => {
                output.push(char::from(ALPHABET[usize::from(first >> 2)]));
                output.push(char::from(
                    ALPHABET[usize::from(((first & 0x03) << 4) | (second >> 4))],
                ));
                output.push(char::from(ALPHABET[usize::from((second & 0x0f) << 2)]));
            }
            [first] => {
                output.push(char::from(ALPHABET[usize::from(first >> 2)]));
                output.push(char::from(ALPHABET[usize::from((first & 0x03) << 4)]));
            }
            _ => {}
        }
    }
    output
}

fn decode_url_safe_base64(input: &str) -> Option<Vec<u8>> {
    if input.len() % 4 == 1 {
        return None;
    }
    let mut output = Vec::with_capacity(input.len().saturating_mul(3) / 4);
    let mut accumulator = 0u32;
    let mut bits = 0u32;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        accumulator = (accumulator << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push(((accumulator >> bits) & 0xff) as u8);
        }
        if bits == 0 {
            accumulator = 0;
        } else {
            accumulator &= (1u32 << bits) - 1;
        }
    }
    if accumulator != 0 || encode_url_safe_base64(&output) != input {
        return None;
    }
    Some(output)
}

fn check_response(status_code: u16, body: &[u8], op: &str) -> Result<(), CoreError> {
    if !(200..300).contains(&status_code) {
        return Err(CoreError::new(ErrorCode::HttpStatus, op));
    }
    if body.len() > RESPONSE_LIMIT {
        return Err(CoreError::new(ErrorCode::ResponseTooLarge, op));
    }
    Ok(())
}

fn invalid(op: &str) -> CoreError {
    CoreError::new(ErrorCode::InvalidArgument, op)
}

fn protocol(op: &str) -> CoreError {
    CoreError::new(ErrorCode::Protocol, op)
}

fn has_control_chars(value: &str) -> bool {
    value.chars().any(char::is_control)
}

fn valid_numeric_identity(value: &str) -> bool {
    (4..=25).contains(&value.len())
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && value.bytes().any(|byte| byte != b'0')
}

fn is_decimal(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn array<'a>(value: Option<&'a Value>, op: &str) -> Result<&'a [Value], CoreError> {
    match value {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(rows)) if rows.len() <= COLLECTION_LIMIT => Ok(rows),
        Some(Value::Array(_)) => Err(protocol(op)),
        _ => Err(protocol(op)),
    }
}

fn object_list<'a>(value: Option<&'a Value>, op: &str) -> Result<Vec<&'a Value>, CoreError> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Object(_)) => Ok(vec![value.ok_or_else(|| protocol(op))?]),
        Some(Value::Array(rows)) if rows.len() <= COLLECTION_LIMIT => {
            // Ignore malformed individual cards but retain every valid neighbour.
            Ok(rows.iter().filter(|row| row.is_object()).collect())
        }
        Some(Value::Array(_)) => Err(protocol(op)),
        // An unexpected container is treated as an empty set of search cards.
        // The endpoint is mixed-content; it must not take down valid items from
        // other cells merely because one cell changes shape.
        _ => Ok(Vec::new()),
    }
}

fn wire_string(value: Option<&Value>) -> Result<String, CoreError> {
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(Value::Number(number)) => Ok(number.to_string()),
        _ => Err(protocol("catalog.wire_string")),
    }
}

fn preferred_wire_string(
    primary: Option<&Value>,
    secondary: Option<&Value>,
) -> Result<String, CoreError> {
    let first = wire_string(primary)?;
    if !first.is_empty() {
        return Ok(first);
    }
    wire_string(secondary)
}

fn integer(value: Option<&Value>) -> Result<Option<i64>, CoreError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_i64()
            .map(Some)
            .ok_or_else(|| protocol("catalog.integer")),
        _ => Err(protocol("catalog.integer")),
    }
}

fn bool_value(value: Option<&Value>, op: &str) -> Result<bool, CoreError> {
    match value {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        _ => Err(protocol(op)),
    }
}

fn encode_component(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte == b' ' {
            // Go net/url.QueryEscape encodes spaces as plus in query components.
            encoded.push('+');
        } else if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    encoded
}

fn cover_expiry(url: &str) -> Option<GoTime> {
    let (_, query) = url.split_once('?')?;
    let seconds = query
        .split('&')
        .filter_map(|part| part.split_once('='))
        .find_map(|(key, value)| (key == "x-expires").then_some(value))?
        .parse::<i64>()
        .ok()?;
    if seconds <= 0 {
        return None;
    }
    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = day_seconds / 3_600;
    let minute = (day_seconds % 3_600) / 60;
    let second = day_seconds % 60;
    GoTime::parse(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
    ))
    .ok()
}

fn civil_from_days(days_since_epoch: i64) -> (i64, i64, i64) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    (year + if month <= 2 { 1 } else { 0 }, month, day)
}

impl V103CatalogProtocol {
    /// Builds the signed category-tab request with the legacy query order.
    pub fn build_category_front_request(
        &self,
        profile: &DeviceProfile,
        category_id: &str,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        let category_id = category_id.trim();
        if !valid_category_id(category_id) || timestamp_ms == 0 {
            return Err(invalid("catalog.category_front.request"));
        }
        let mut pairs = self.device_query_pairs(profile)?;
        pairs.extend([
            ("category_id".to_owned(), category_id.to_owned()),
            ("count".to_owned(), "20".to_owned()),
            ("offset".to_owned(), "0".to_owned()),
            ("user_is_login".to_owned(), "0".to_owned()),
        ]);
        self.build_get(
            CATEGORY_FRONT_PATH,
            pairs,
            profile,
            timestamp_ms,
            request_nonce,
        )
    }

    /// Parses the audience tab configuration. The client layer fills the
    /// request category ID, matching Go Core's parser/client split.
    pub fn parse_category_front_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<CatalogCategories, CoreError> {
        check_response(status_code, body, "catalog.category_front.parse")?;
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.category_front.decode"))?;
        if !root.is_object() {
            return Err(protocol("catalog.category_front.envelope"));
        }
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.category_front.service_code"));
        }
        let data = match root.get("data") {
            None | Some(Value::Null) => None,
            Some(Value::Object(object)) => Some(object),
            _ => return Err(protocol("catalog.category_front.data")),
        };
        let config = match data.and_then(|object| object.get("category_tab_config")) {
            None | Some(Value::Null) => None,
            Some(Value::Object(object)) => Some(object),
            _ => return Err(protocol("catalog.category_front.config")),
        };
        let default_tab = category_integer(
            config.and_then(|object| object.get("default_tab")),
            1000,
            "catalog.category_front.default_tab",
        )?;
        let raw_tabs = category_array(
            config.and_then(|object| object.get("tab_type_list")),
            CATEGORY_TAB_LIMIT,
            "catalog.category_front.tabs",
        )?;
        let raw_names = category_array(
            config.and_then(|object| object.get("tab_name_list")),
            CATEGORY_TAB_LIMIT,
            "catalog.category_front.names",
        )?;
        let mut names = Vec::with_capacity(raw_names.len());
        for value in raw_names {
            names.push(
                value
                    .as_str()
                    .ok_or_else(|| protocol("catalog.category_front.name"))?
                    .to_owned(),
            );
        }
        let mut tabs = Vec::with_capacity(raw_tabs.len());
        for (index, raw_tab) in raw_tabs.iter().enumerate() {
            let value = wire_string(Some(raw_tab))?;
            if value.is_empty() || value.len() > 16 {
                return Err(protocol("catalog.category_front.tab_value"));
            }
            tabs.push(CatalogCategoryFilterOption {
                name: names.get(index).cloned().unwrap_or_default(),
                value,
            });
        }
        let mut result = CatalogCategories {
            category_id: String::new(),
            default_tab,
            tabs,
        };
        validate_category_tabs(&mut result)?;
        Ok(result)
    }

    /// Builds the signed category list query. Supported filters are appended
    /// in the fixed Go order rather than map iteration order.
    pub fn build_category_landing_request(
        &self,
        profile: &DeviceProfile,
        category_id: &str,
        options: &CatalogCategoryLandingRequestOptions,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        let category_id = category_id.trim();
        if !valid_category_id(category_id)
            || options.offset > CATEGORY_OFFSET_LIMIT
            || timestamp_ms == 0
        {
            return Err(invalid("catalog.category_landing.request"));
        }
        let tab = normalize_category_tab(&options.tab)?;
        let filters = normalize_category_filters(&options.filters)?;
        let mut pairs = self.device_query_pairs(profile)?;
        pairs.push(("category_id".to_owned(), category_id.to_owned()));
        if tab != "8" {
            pairs.push(("query_gender".to_owned(), tab));
        }
        for (filter_key, parameter) in CATEGORY_FILTER_KEYS {
            if let Some(value) = filters.get(filter_key) {
                pairs.push((parameter.to_owned(), value.clone()));
            }
        }
        pairs.extend([
            ("count".to_owned(), "20".to_owned()),
            ("offset".to_owned(), options.offset.to_string()),
            ("user_is_login".to_owned(), "0".to_owned()),
        ]);
        self.build_get(
            CATEGORY_LANDING_PATH,
            pairs,
            profile,
            timestamp_ms,
            request_nonce,
        )
    }

    /// Parses bounded category filter metadata and book rows. The next offset
    /// is separate so the host can construct the opaque cat1 cursor.
    pub fn parse_category_landing_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<(CatalogCategoryLandingPage, usize), CoreError> {
        check_response(status_code, body, "catalog.category_landing.parse")?;
        let root: Value = serde_json::from_slice(body)
            .map_err(|_| protocol("catalog.category_landing.decode"))?;
        if !root.is_object() {
            return Err(protocol("catalog.category_landing.envelope"));
        }
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.category_landing.service_code"));
        }
        let data = match root.get("data") {
            None | Some(Value::Null) => None,
            Some(Value::Object(object)) => Some(object),
            _ => return Err(protocol("catalog.category_landing.data")),
        };
        let offset = category_integer(
            data.and_then(|object| object.get("offset")),
            CATEGORY_OFFSET_LIMIT as i64,
            "catalog.category_landing.offset",
        )? as usize;
        let has_more = bool_value(
            data.and_then(|object| object.get("has_more")),
            "catalog.category_landing.has_more",
        )?;
        let category = match data.and_then(|object| object.get("category")) {
            None | Some(Value::Null) => None,
            Some(Value::Object(object)) => Some(object),
            _ => return Err(protocol("catalog.category_landing.category")),
        };
        let category_id = wire_string(category.and_then(|object| object.get("id")))?
            .trim()
            .to_owned();
        let category_name = strict_optional_text(
            category.and_then(|object| object.get("name")),
            "catalog.category_landing.category_name",
        )?
        .trim()
        .to_owned();
        let description = strict_optional_text(
            category.and_then(|object| object.get("description")),
            "catalog.category_landing.description",
        )?
        .trim()
        .to_owned();

        let mut filters = Vec::new();
        if let Some(rule_value) = data.and_then(|object| object.get("rule")) {
            if !rule_value.is_null() {
                let rule = rule_value
                    .as_object()
                    .ok_or_else(|| protocol("catalog.category_landing.rules"))?;
                for (key, _) in CATEGORY_FILTER_KEYS {
                    let Some(raw_options) = rule.get(key) else {
                        continue;
                    };
                    let option_rows = category_array(
                        Some(raw_options),
                        CATEGORY_FILTER_OPTION_LIMIT,
                        "catalog.category_landing.filter_options",
                    )?;
                    let mut options = Vec::with_capacity(option_rows.len());
                    for option in option_rows {
                        let option = option
                            .as_object()
                            .ok_or_else(|| protocol("catalog.category_landing.filter_option"))?;
                        let name = strict_optional_text(
                            option.get("name"),
                            "catalog.category_landing.filter_name",
                        )?;
                        let value = wire_string(option.get("value"))?;
                        options.push(CatalogCategoryFilterOption { name, value });
                    }
                    filters.push(CatalogCategoryFilterGroup {
                        key: key.to_owned(),
                        options,
                    });
                }
            }
        }

        let raw_books = category_array(
            data.and_then(|object| object.get("book_info")),
            CATEGORY_ITEM_LIMIT,
            "catalog.category_landing.books",
        )?;
        let mut items = Vec::with_capacity(raw_books.len());
        for raw_book in raw_books {
            let book = raw_book
                .as_object()
                .ok_or_else(|| protocol("catalog.category_landing.book"))?;
            let id = wire_string(book.get("book_id"))?.trim().to_owned();
            let title =
                strict_optional_text(book.get("book_name"), "catalog.category_landing.book_title")?
                    .trim()
                    .to_owned();
            let abstract_text = strict_optional_text(
                book.get("abstract"),
                "catalog.category_landing.book_description",
            )?;
            let author =
                strict_optional_text(book.get("author"), "catalog.category_landing.book_author")?
                    .trim()
                    .to_owned();
            let cover_url =
                strict_optional_text(book.get("thumb_url"), "catalog.category_landing.book_cover")?
                    .trim()
                    .to_owned();
            let category_name = strict_optional_text(
                book.get("category"),
                "catalog.category_landing.book_category",
            )?
            .trim()
            .to_owned();
            let words = category_integer(
                book.get("word_number"),
                100_000_000_000,
                "catalog.category_landing.book_words",
            )?;
            let score = wire_string(book.get("score"))?.trim().to_owned();
            items.push(CatalogCategoryBook {
                id,
                title,
                description: category_one_line_text(&abstract_text),
                author,
                cover_url,
                category: category_name,
                words,
                score,
            });
        }

        let mut result = CatalogCategoryLandingPage {
            category_id,
            category_name,
            description,
            filters,
            items,
            has_more,
            cursor: String::new(),
        };
        validate_category_landing_page(&mut result)?;
        Ok((result, offset))
    }

    /// Encodes Go Core's canonical JSON/BTreeMap-compatible cat1 cursor.
    pub fn encode_category_landing_cursor(
        category_id: &str,
        tab: &str,
        filters: &BTreeMap<String, String>,
        offset: usize,
    ) -> Result<String, CoreError> {
        let category_id = category_id.trim();
        let tab = normalize_category_tab(tab)?;
        let filters = normalize_category_filters(filters)?;
        if !valid_category_id(category_id) || offset == 0 || offset > CATEGORY_OFFSET_LIMIT {
            return Err(invalid("catalog.category_landing.cursor"));
        }
        let cursor = CategoryLandingCursorWire {
            version: 1,
            category_id: category_id.to_owned(),
            tab,
            filters,
            offset,
        };
        let payload = serde_json::to_vec(&cursor)
            .map_err(|_| protocol("catalog.category_landing.cursor_encode"))?;
        let token = format!("cat1.{}", encode_url_safe_base64(&payload));
        if token.len() > CATEGORY_CURSOR_LIMIT {
            return Err(invalid("catalog.category_landing.cursor_size"));
        }
        Ok(token)
    }

    /// Decodes an opaque category cursor, returning its bound category,
    /// audience tab, filters and offset.
    pub fn decode_category_landing_cursor(
        token: &str,
    ) -> Result<Option<CatalogCategoryLandingCursor>, CoreError> {
        if token.is_empty() {
            return Ok(None);
        }
        if token.len() > CATEGORY_CURSOR_LIMIT {
            return Err(invalid("catalog.category_landing.cursor"));
        }
        let encoded = token
            .strip_prefix("cat1.")
            .ok_or_else(|| invalid("catalog.category_landing.cursor"))?;
        let payload = decode_url_safe_base64(encoded)
            .filter(|bytes| encode_url_safe_base64(bytes) == encoded)
            .ok_or_else(|| invalid("catalog.category_landing.cursor"))?;
        let mut cursor: CategoryLandingCursorWire = serde_json::from_slice(&payload)
            .map_err(|_| invalid("catalog.category_landing.cursor"))?;
        if cursor.version != 1
            || !valid_category_id(&cursor.category_id)
            || !(cursor.tab == "8" || cursor.tab == "1" || cursor.tab == "0")
            || cursor.offset == 0
            || cursor.offset > CATEGORY_OFFSET_LIMIT
        {
            return Err(invalid("catalog.category_landing.cursor"));
        }
        cursor.filters = normalize_category_filters(&cursor.filters)
            .map_err(|_| invalid("catalog.category_landing.cursor"))?;
        Ok(Some(CatalogCategoryLandingCursor {
            category_id: cursor.category_id,
            tab: cursor.tab,
            filters: cursor.filters,
            offset: cursor.offset,
        }))
    }

    /// Resolves caller options against a cursor and rejects category/tab/filter
    /// changes instead of silently continuing a different result stream.
    pub fn resolve_category_landing_options(
        category_id: &str,
        options: &CatalogCategoryLandingOptions,
    ) -> Result<CatalogCategoryLandingRequestOptions, CoreError> {
        let category_id = category_id.trim();
        if !valid_category_id(category_id) {
            return Err(invalid("catalog.category_landing.category_id"));
        }
        let requested_tab = normalize_category_tab(&options.tab)?;
        let requested_filters = normalize_category_filters(&options.filters)?;
        if options.cursor.is_empty() {
            return Ok(CatalogCategoryLandingRequestOptions {
                tab: requested_tab,
                filters: requested_filters,
                offset: 0,
            });
        }
        let Some(cursor) = Self::decode_category_landing_cursor(&options.cursor)? else {
            return Err(invalid("catalog.category_landing.cursor"));
        };
        if cursor.category_id != category_id
            || (!options.tab.trim().is_empty() && requested_tab != cursor.tab)
            || (!options.filters.is_empty() && requested_filters != cursor.filters)
        {
            return Err(invalid("catalog.category_landing.cursor_binding"));
        }
        Ok(CatalogCategoryLandingRequestOptions {
            tab: cursor.tab,
            filters: cursor.filters,
            offset: cursor.offset,
        })
    }
}

fn valid_category_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= CATEGORY_ID_LIMIT
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && value != "0"
}

fn normalize_category_tab(value: &str) -> Result<String, CoreError> {
    match value.trim() {
        "" | "8" => Ok("8".to_owned()),
        "1" => Ok("1".to_owned()),
        "0" => Ok("0".to_owned()),
        _ => Err(invalid("catalog.category_landing.tab")),
    }
}

fn normalize_category_filters(
    filters: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, CoreError> {
    if filters.len() > CATEGORY_FILTER_GROUP_LIMIT {
        return Err(invalid("catalog.category_landing.filters"));
    }
    let mut result = BTreeMap::new();
    for (key, value) in filters {
        if !CATEGORY_FILTER_KEYS.iter().any(|(known, _)| known == key) {
            return Err(invalid("catalog.category_landing.filter_key"));
        }
        let value = value.trim();
        if value.is_empty() || value.len() > 128 || has_control_chars(value) {
            return Err(invalid("catalog.category_landing.filter_value"));
        }
        result.insert(key.clone(), value.to_owned());
    }
    Ok(result)
}

fn category_array<'a>(
    value: Option<&'a Value>,
    limit: usize,
    op: &str,
) -> Result<&'a [Value], CoreError> {
    match value {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(rows)) if rows.len() <= limit => Ok(rows),
        _ => Err(protocol(op)),
    }
}

fn category_integer(value: Option<&Value>, maximum: i64, op: &str) -> Result<i64, CoreError> {
    let text = wire_string(value)?;
    if text.is_empty() {
        return Ok(0);
    }
    let parsed = text.parse::<i64>().map_err(|_| protocol(op))?;
    if parsed < 0 || parsed > maximum {
        return Err(protocol(op));
    }
    Ok(parsed)
}

fn validate_category_tabs(result: &mut CatalogCategories) -> Result<(), CoreError> {
    if result.default_tab < 0
        || result.default_tab > 1000
        || result.tabs.is_empty()
        || result.tabs.len() > CATEGORY_TAB_LIMIT
    {
        return Err(protocol("catalog.category_front.bounds"));
    }
    let mut seen = HashSet::new();
    for tab in &mut result.tabs {
        tab.name = tab.name.trim().to_owned();
        tab.value = tab.value.trim().to_owned();
        if tab.name.is_empty()
            || tab.name.len() > 128
            || has_control_chars(&tab.name)
            || tab.value.is_empty()
            || tab.value.len() > 16
            || has_control_chars(&tab.value)
            || !seen.insert(tab.value.clone())
        {
            return Err(protocol("catalog.category_front.tab"));
        }
    }
    Ok(())
}

fn category_one_line_text(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect()
}

fn validate_category_landing_page(
    result: &mut CatalogCategoryLandingPage,
) -> Result<(), CoreError> {
    if (!result.category_id.is_empty() && !valid_category_id(&result.category_id))
        || result.category_name.len() > CATEGORY_TEXT_LIMIT
        || has_control_chars(&result.category_name)
        || result.description.len() > 2048
        || has_control_chars(&result.description)
        || result.filters.len() > CATEGORY_FILTER_GROUP_LIMIT
        || result.items.len() > CATEGORY_ITEM_LIMIT
    {
        return Err(protocol("catalog.category_landing.bounds"));
    }
    let mut seen_groups = HashSet::new();
    for group in &mut result.filters {
        if !CATEGORY_FILTER_KEYS
            .iter()
            .any(|(key, _)| *key == group.key)
            || !seen_groups.insert(group.key.clone())
            || group.options.len() > CATEGORY_FILTER_OPTION_LIMIT
        {
            return Err(protocol("catalog.category_landing.filter_group"));
        }
        let mut seen_values = HashSet::new();
        for option in &mut group.options {
            option.name = option.name.trim().to_owned();
            option.value = option.value.trim().to_owned();
            if option.name.is_empty()
                || option.name.len() > 128
                || has_control_chars(&option.name)
                || option.value.is_empty()
                || option.value.len() > 128
                || has_control_chars(&option.value)
                || !seen_values.insert(option.value.clone())
            {
                return Err(protocol("catalog.category_landing.filter_option"));
            }
        }
    }
    for item in &mut result.items {
        item.id = item.id.trim().to_owned();
        item.title = item.title.trim().to_owned();
        if !valid_catalog_series_id(&item.id)
            || item.id == "0"
            || item.title.is_empty()
            || item.title.len() > CATEGORY_TEXT_LIMIT
            || has_control_chars(&item.title)
            || item.description.len() > 512
            || has_control_chars(&item.description)
            || item.author.len() > 256
            || has_control_chars(&item.author)
            || item.category.len() > 128
            || has_control_chars(&item.category)
            || item.words < 0
            || item.words > 100_000_000_000
            || item.score.len() > 64
            || has_control_chars(&item.score)
        {
            return Err(protocol("catalog.category_landing.book_fields"));
        }
        validate_season_cover_url(&item.cover_url)
            .map_err(|_| protocol("catalog.category_landing.book_cover"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{CatalogAlbum, V103CatalogProtocol};
    use crate::transport::{
        CancellationToken, HttpClient, HttpResponse, RedirectPolicy, RequestBudget, RoundTripper,
        TransportLimits, parse_absolute_url,
    };
    use core_model::{CatalogSearchOptions, CoreError, DeviceProfile, ErrorCode};
    use serde_json::json;

    fn fixture_device_profile() -> Result<DeviceProfile, serde_json::Error> {
        serde_json::from_str(include_str!(
            "../../../fixtures/m3/registered_device_profile.json"
        ))
    }
    use std::sync::Arc;
    use std::time::Instant;

    struct FixtureServer;

    impl RoundTripper for FixtureServer {
        fn round_trip(
            &self,
            request: &crate::transport::HttpRequest,
            _cancel: &CancellationToken,
            _deadline: Instant,
            _limits: TransportLimits,
        ) -> Result<HttpResponse, CoreError> {
            let path = parse_absolute_url(&request.url)
                .map(|parsed| parsed.path)
                .unwrap_or_default();
            let body = match path.as_str() {
                "/novel/player/album_detail/v1/" => {
                    include_bytes!("../../../fixtures/m3/catalog_album_response.json").to_vec()
                }
                "/reading/bookapi/search/tab/v" => {
                    include_bytes!("../../../fixtures/m3/catalog_search_response.json").to_vec()
                }
                "/reading/bookapi/search/suggest/v1/" => {
                    include_bytes!("../../../fixtures/m3/search_suggestions_response.json").to_vec()
                }
                "/reading/bookapi/search/cue/v1/" => {
                    include_bytes!("../../../fixtures/m3/search_cues_response.json").to_vec()
                }
                "/reading/bookapi/plan/v1/" if request.url.contains("from=search_input_page") => {
                    include_bytes!("../../../fixtures/m3/hot_search_response.json").to_vec()
                }
                "/reading/bookapi/plan/v1/"
                    if request.url.contains("from=select_panel_recommend") =>
                {
                    include_bytes!("../../../fixtures/m3/series_recommendations_response.json")
                        .to_vec()
                }
                "/reading/bookapi/plan/v1/" => {
                    include_bytes!("../../../fixtures/m3/series_seasons_response.json").to_vec()
                }
                _ => {
                    return Err(CoreError::new(
                        ErrorCode::ProtocolUnavailable,
                        "fake_server.route",
                    ));
                }
            };
            Ok(HttpResponse {
                status: 200,
                final_url: request.url.clone(),
                headers: Vec::new(),
                body,
            })
        }
    }

    #[test]
    fn album_request_and_parser_match_go_contract() -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let profile = fixture_device_profile()?;
        let request =
            protocol.build_album_request(&profile, "7100000000000801", 1_796_382_733_456, 21)?;
        assert_eq!(request.method, "POST");
        assert!(request.signed);
        let parsed_url = parse_absolute_url(&request.url)
            .ok_or_else(|| std::io::Error::other("album builder emitted an invalid URL"))?;
        assert_eq!(parsed_url.path, "/novel/player/album_detail/v1/");
        assert!(
            request
                .url
                .ends_with("ts=1796382733&_rticket=1796382733456")
        );
        for (name, value) in [
            ("aid", "8662"),
            ("device_id", "7100000000000011"),
            ("iid", "7200000000000022"),
        ] {
            assert!(request.url.contains(&format!("{name}={value}")));
        }
        let body = request.body.as_deref().ok_or("album POST body missing")?;
        let body_json: serde_json::Value = serde_json::from_slice(body)?;
        assert_eq!(body_json["album_id"], "7100000000000801");
        assert_eq!(body_json["biz_param"]["video_platform"], 3);
        assert_eq!(body_json["need_video_detail_info"], true);
        assert_eq!(body_json["series_ids"], serde_json::json!([]));
        let header = |name: &str| {
            request
                .headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(
            header("Content-Type"),
            Some("application/json; charset=UTF-8")
        );
        let stub = header("x-ss-stub").ok_or("x-ss-stub missing")?;
        assert_eq!(stub.len(), 32);
        assert!(
            stub.bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_lowercase())
        );

        let parsed = protocol.parse_album_response(
            200,
            include_bytes!("../../../fixtures/m3/catalog_album_response.json"),
            "7100000000000801",
        )?;
        let expected: CatalogAlbum = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m3/catalog_album_expected.json"
        ))?;
        assert_eq!(parsed, expected);

        let envelope: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m3/catalog_album_response.json"
        ))?;
        let encoded_data = envelope["data"]["album_data"].to_string();
        let string_wrapped = serde_json::json!({"code":"0","data":{"album_data":encoded_data}});
        let string_body = serde_json::to_vec(&string_wrapped)?;
        assert_eq!(
            protocol.parse_album_response(200, &string_body, "7100000000000801")?,
            expected
        );

        let fallback = protocol.parse_album_response(
            200,
            include_bytes!("../../../fixtures/m3/catalog_album_fallback_response.json"),
            "7100000000000801",
        )?;
        assert_eq!(fallback.seasons.len(), 1);
        assert_eq!(fallback.seasons[0].series_id, "7100000000000804");
        assert_eq!(fallback.seasons[0].title, "Fallback season");

        let empty = protocol.parse_album_response(
            200,
            br#"{"code":0,"data":{"album_data":{"album_id":"7100000000000801"}}}"#,
            "7100000000000801",
        )?;
        assert!(empty.seasons.is_empty());
        assert_eq!(
            empty.cover_expires_at.as_str(),
            core_model::go_time::GO_ZERO_TIME
        );
        assert_eq!(
            serde_json::to_value(&empty)?["seasons"],
            serde_json::json!([])
        );
        Ok(())
    }

    #[test]
    fn album_rejects_invalid_payloads_and_enforces_go_bounds()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let invalid: [(u16, &[u8]); 7] = [
            (502, b"{}"),
            (200, b"not-json"),
            (200, br#"{"code":101001,"message":"anonymous denied","data":{}}"#),
            (200, br#"{"code":0,"data":{"album_data":"not-json"}}"#),
            (200, br#"{"code":0,"data":{"album_data":{"album_id":"7100000000000999"}}}"#),
            (200, br#"{"code":0,"data":{"album_data":{"album_id":"7100000000000801","series_list":[{"series_id":"bad"}]}}}"#),
            (200, br#"{"code":0,"data":{"album_data":{"album_id":"7100000000000801","album_cover":"javascript:alert(1)"}}}"#),
        ];
        for (status, body) in invalid {
            assert!(
                protocol
                    .parse_album_response(status, body, "7100000000000801")
                    .is_err(),
                "accepted invalid album payload: {}",
                String::from_utf8_lossy(body)
            );
        }
        assert!(protocol.parse_album_response(200, b"{}", "bad").is_err());
        let too_many = (0..101)
            .map(|index| serde_json::json!({"series_id":format!("710000000000{:04}", index+1000)}))
            .collect::<Vec<_>>();
        let body = serde_json::to_vec(&serde_json::json!({
            "code":0,
            "data":{"album_data":{"album_id":"7100000000000801","series_list":too_many}}
        }))?;
        assert!(
            protocol
                .parse_album_response(200, &body, "7100000000000801")
                .is_err()
        );
        let too_long = serde_json::json!({
            "code":0,
            "data":{"album_data":{"album_id":"7100000000000801","album_title":"x".repeat(513)}}
        });
        assert!(
            protocol
                .parse_album_response(200, &serde_json::to_vec(&too_long)?, "7100000000000801")
                .is_err()
        );
        let mut oversized = vec![b' '; 8 * 1024 * 1024 + 1];
        assert!(
            protocol
                .parse_album_response(200, &oversized, "7100000000000801")
                .is_err()
        );
        oversized.clear();
        assert!(
            protocol
                .build_album_request(&fixture_device_profile()?, "bad", 1_796_382_733_456, 1)
                .is_err()
        );
        assert!(
            protocol
                .build_album_request(&fixture_device_profile()?, "7100000000000801", 0, 1)
                .is_err()
        );
        assert!(
            protocol
                .build_album_request(
                    &fixture_device_profile()?,
                    "7100000000000801",
                    1_796_382_733_456,
                    i32::MAX as u32 + 1
                )
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn album_fixture_round_trips_through_bounded_http_client()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let profile = fixture_device_profile()?;
        let client = HttpClient::new(Arc::new(FixtureServer), TransportLimits::default())?;
        let cancel = CancellationToken::default();
        let budget = RequestBudget::new(1);
        let request =
            protocol.build_album_request(&profile, "7100000000000801", 1_796_382_733_456, 22)?;
        let response = client.execute(&request, &cancel, &budget, RedirectPolicy::Deny)?;
        let album =
            protocol.parse_album_response(response.status, &response.body, "7100000000000801")?;
        assert_eq!(album.id, "7100000000000801");
        assert_eq!(album.seasons.len(), 2);
        assert_eq!(budget.used(), 1);
        Ok(())
    }

    #[test]
    fn fixture_fake_server_serves_all_three_catalog_routes()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let profile = fixture_device_profile()?;
        let client = HttpClient::new(Arc::new(FixtureServer), TransportLimits::default())?;
        let cancel = CancellationToken::default();
        let budget = RequestBudget::new(4);
        let search = protocol.build_search_request(
            &profile,
            &CatalogSearchOptions {
                query: "合成搜索".to_owned(),
                cursor: String::new(),
                page_size: 20,
                filters: None,
            },
            1_796_292_672_000,
            123,
        )?;
        let search_response = client.execute(&search, &cancel, &budget, RedirectPolicy::Deny)?;
        assert_eq!(
            protocol
                .parse_search_response(search_response.status, &search_response.body)?
                .items
                .map_or(0, |items| items.len()),
            1
        );

        let suggestion =
            protocol.build_search_suggestions_request(&profile, "合成", 1_796_292_672_000, 124)?;
        let suggestion_response =
            client.execute(&suggestion, &cancel, &budget, RedirectPolicy::Deny)?;
        assert_eq!(
            protocol
                .parse_search_suggestions_response(
                    suggestion_response.status,
                    &suggestion_response.body
                )?
                .len(),
            1
        );

        let cues = protocol.build_search_cues_request(&profile, 1_796_292_672_000, 125)?;
        let cues_response = client.execute(&cues, &cancel, &budget, RedirectPolicy::Deny)?;
        assert_eq!(
            protocol
                .parse_search_cues_response(cues_response.status, &cues_response.body)?
                .len(),
            2
        );
        let hot_search = protocol.build_hot_search_request(&profile, 1_796_382_733_456, 128)?;
        let hot_response = client.execute(&hot_search, &cancel, &budget, RedirectPolicy::Deny)?;
        let hot = protocol.parse_hot_search_response(hot_response.status, &hot_response.body)?;
        assert_eq!(hot.guesses.len(), 1);
        assert_eq!(hot.boards.len(), 1);
        assert_eq!(hot.boards[0].topics.len(), 1);
        assert_eq!(budget.used(), 4);
        Ok(())
    }

    #[test]
    fn hot_search_rejects_malformed_nested_and_out_of_range_values() {
        let protocol = V103CatalogProtocol::default();
        assert!(protocol.parse_hot_search_response(503, b"{}").is_err());
        assert!(
            protocol
                .parse_hot_search_response(
                    200,
                    br#"{"code":"0","data":[{"lynx_data":"not-json"}]}"#,
                )
                .is_err()
        );
        assert!(
            protocol
                .parse_hot_search_response(
                    200,
                    br#"{"code":"0","data":[{"lynx_data":[{"video_data":[{"series_id":"7300000000000001","title":"bad cover","cover":"javascript:alert(1)"}]}]}]}"#,
                )
                .is_err()
        );
        assert!(
            protocol
                .parse_hot_search_response(
                    200,
                    br#"{"code":"0","data":[{"lynx_data":[{"video_data":[{"series_id":"7300000000000001","title":"bad count","episode_cnt":"many"}]}]}]}"#,
                )
                .is_err()
        );
    }

    #[test]
    fn search_request_validation_rejects_invalid_cursor_page_and_filter()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let profile = fixture_device_profile()?;
        let mut options = CatalogSearchOptions {
            query: "valid".to_owned(),
            cursor: "-1".to_owned(),
            page_size: 20,
            filters: None,
        };
        assert!(
            protocol
                .build_search_request(&profile, &options, 1_796_292_672_000, 1)
                .is_err()
        );

        options.cursor.clear();
        options.page_size = 51;
        assert!(
            protocol
                .build_search_request(&profile, &options, 1_796_292_672_000, 1)
                .is_err()
        );

        options.page_size = 20;
        options.filters = Some(vec!["unrecognized_filter".to_owned()]);
        assert!(
            protocol
                .build_search_request(&profile, &options, 1_796_292_672_000, 1)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn response_parsers_reject_http_errors_and_oversized_bodies() {
        let protocol = V103CatalogProtocol::default();
        assert!(protocol.parse_search_response(503, b"{}").is_err());
        assert!(
            protocol
                .parse_search_suggestions_response(503, b"{}")
                .is_err()
        );
        assert!(protocol.parse_search_cues_response(503, b"{}").is_err());

        let oversized = vec![b' '; 8 * 1024 * 1024 + 1];
        assert!(protocol.parse_search_response(200, &oversized).is_err());
        assert!(
            protocol
                .parse_search_suggestions_response(200, &oversized)
                .is_err()
        );
        assert!(
            protocol
                .parse_search_cues_response(200, &oversized)
                .is_err()
        );
    }

    #[test]
    fn series_seasons_request_and_parser_match_go_contract()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let profile = fixture_device_profile()?;
        let request = protocol.build_series_seasons_request(
            &profile,
            "7100000000000701",
            "9c858901-8a57-4791-81fe-4c455b099bc9",
            1_796_382_733_456,
            17,
        )?;
        assert_eq!(request.method, "GET");
        assert!(request.signed);
        let parsed_url = parse_absolute_url(&request.url)
            .ok_or_else(|| std::io::Error::other("request builder emitted an invalid URL"))?;
        assert_eq!(parsed_url.path, "/reading/bookapi/plan/v1/");
        for pair in [
            "book_id=7100000000000701",
            "from=single_col_same_ip_series",
            "scene=10",
            "session_uuid=9c858901-8a57-4791-81fe-4c455b099bc9",
            "user_is_login=0",
            "filter_ids=7100000000000701",
        ] {
            assert!(
                request.url.contains(pair),
                "missing {pair} in {}",
                request.url
            );
        }
        assert!(
            request
                .url
                .ends_with("ts=1796382733&_rticket=1796382733456")
        );

        let body = include_bytes!("../../../fixtures/m3/series_seasons_response.json");
        let parsed = protocol.parse_series_seasons_response(200, body)?;
        let expected: Vec<super::CatalogAlbumSeason> = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m3/series_seasons_expected.json"
        ))?;
        assert_eq!(parsed, expected);
        Ok(())
    }

    #[test]
    fn series_seasons_rejects_invalid_inputs_and_limits() -> Result<(), Box<dyn std::error::Error>>
    {
        let protocol = V103CatalogProtocol::default();
        let profile = fixture_device_profile()?;
        assert!(
            protocol
                .build_series_seasons_request(
                    &profile,
                    "bad",
                    "9c858901-8a57-4791-81fe-4c455b099bc9",
                    1_796_382_733_456,
                    17,
                )
                .is_err()
        );
        assert!(
            protocol
                .build_series_seasons_request(
                    &profile,
                    "7100000000000701",
                    "not-a-uuid",
                    1_796_382_733_456,
                    17,
                )
                .is_err()
        );
        let invalid_responses: [(u16, &[u8]); 7] = [
            (502, b"{}"),
            (200, b"not-json"),
            (200, br#"{"code":10001,"data":[]}"#),
            (200, br#"{"code":0,"data":[{"show_type":"bad"}]}"#),
            (200, br#"{"code":0,"data":[{"show_type":547,"video_data":[{"series_id":"bad"}]}]}"#),
            (200, br#"{"code":0,"data":[{"show_type":547,"video_data":[{"series_id":"7100000000000701","episode_cnt":"many"}]}]}"#),
            (200, br#"{"code":0,"data":[{"show_type":547,"video_data":[{"series_id":"7100000000000701","cover":"javascript:alert(1)"}]}]}"#),
        ];
        for (status, body) in invalid_responses {
            assert!(
                protocol
                    .parse_series_seasons_response(status, body)
                    .is_err()
            );
        }
        let cells = (0..129)
            .map(|_| serde_json::json!({"show_type":401}))
            .collect::<Vec<_>>();
        let too_many_cells = serde_json::to_vec(&serde_json::json!({"code":0,"data":cells}))?;
        assert!(
            protocol
                .parse_series_seasons_response(200, &too_many_cells)
                .is_err()
        );
        let rows = (0..101)
            .map(|_| serde_json::json!({"series_id":"7100000000000701","title":"Season"}))
            .collect::<Vec<_>>();
        let too_many_rows = serde_json::to_vec(&serde_json::json!({
            "code":0,"data":[{"show_type":547,"video_data":rows}]
        }))?;
        assert!(
            protocol
                .parse_series_seasons_response(200, &too_many_rows)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn series_seasons_fixture_round_trips_through_bounded_http_client()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let profile = fixture_device_profile()?;
        let client = HttpClient::new(Arc::new(FixtureServer), TransportLimits::default())?;
        let cancel = CancellationToken::default();
        let budget = RequestBudget::new(1);
        let request = protocol.build_series_seasons_request(
            &profile,
            "7100000000000701",
            "9c858901-8a57-4791-81fe-4c455b099bc9",
            1_796_382_733_456,
            18,
        )?;
        let response = client.execute(&request, &cancel, &budget, RedirectPolicy::Deny)?;
        let seasons = protocol.parse_series_seasons_response(response.status, &response.body)?;
        assert_eq!(seasons.len(), 2);
        assert_eq!(seasons[0].series_id, "7100000000000703");
        assert_eq!(budget.used(), 1);
        Ok(())
    }

    #[test]
    fn recommendations_contract() -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let profile = fixture_device_profile()?;
        let request = protocol.build_series_recommendations_request(
            &profile,
            "7100000000000701",
            "9c858901-8a57-4791-81fe-4c455b099bc9",
            1_796_382_733_456,
            19,
        )?;
        assert_eq!(request.method, "GET");
        assert!(request.signed);
        for pair in [
            "/reading/bookapi/plan/v1/?",
            "book_id=7100000000000701",
            "from=select_panel_recommend",
            "scene=10",
            "session_uuid=9c858901-8a57-4791-81fe-4c455b099bc9",
            "user_is_login=0",
        ] {
            assert!(request.url.contains(pair), "missing request query {pair}");
        }
        assert!(
            request
                .url
                .ends_with("ts=1796382733&_rticket=1796382733456")
        );

        let parsed = protocol.parse_series_recommendations_response(
            200,
            include_bytes!("../../../fixtures/m3/series_recommendations_response.json"),
        )?;
        let expected: super::CatalogSeriesRecommendations = serde_json::from_slice(
            include_bytes!("../../../fixtures/m3/series_recommendations_expected.json"),
        )?;
        assert_eq!(parsed, expected);
        let fallback = protocol.parse_series_recommendations_response(
            200,
            br#"{"code":0,"session_id":"top-session","data":[
                {"show_type":401,"cell_name":"Fallback","video_data":[
                    {"series_id":"7100000000000705","title":"Fallback work"}
                ]},
                {"show_type":402,"cell_name":"Later","video_data":[
                    {"series_id":"7100000000000706","title":"Later work"}
                ]}
            ]}"#,
        )?;
        assert_eq!(fallback.cell_title, "Fallback");
        assert_eq!(fallback.session_id, "top-session");
        assert_eq!(fallback.items.len(), 1);
        assert_eq!(fallback.items[0].id, "7100000000000705");
        Ok(())
    }

    #[test]
    fn recommendations_reject_invalid_inputs_and_limits() -> Result<(), Box<dyn std::error::Error>>
    {
        let protocol = V103CatalogProtocol::default();
        let profile = fixture_device_profile()?;
        assert!(
            protocol
                .build_series_recommendations_request(
                    &profile,
                    "bad",
                    "9c858901-8a57-4791-81fe-4c455b099bc9",
                    1_796_382_733_456,
                    19,
                )
                .is_err()
        );
        assert!(
            protocol
                .build_series_recommendations_request(
                    &profile,
                    "7100000000000701",
                    "not-a-uuid",
                    1_796_382_733_456,
                    19,
                )
                .is_err()
        );
        for (status, body) in [
            (502, b"{}".as_slice()),
            (200, b"not-json".as_slice()),
            (200, br#"{"code":10001,"data":[]}"#.as_slice()),
            (200, br#"{"code":0,"data":[{"show_type":"bad"}]}"#.as_slice()),
            (200, br#"{"code":0,"data":[{"show_type":160,"video_data":[{"series_id":"bad","title":"bad"}]}]}"#.as_slice()),
            (200, br#"{"code":0,"session_id":"bad\nvalue","data":[]}"#.as_slice()),
            (200, br#"{"code":0,"data":[{"show_type":160,"video_data":[{"series_id":"7100000000000705","title":"Work","episode_cnt":"many"}]}]}"#.as_slice()),
        ] {
            assert!(
                protocol
                    .parse_series_recommendations_response(status, body)
                    .is_err()
            );
        }
        let cells = (0..129).map(|_| serde_json::json!({})).collect::<Vec<_>>();
        let too_many_cells = serde_json::to_vec(&serde_json::json!({"code":0,"data":cells}))?;
        assert!(
            protocol
                .parse_series_recommendations_response(200, &too_many_cells)
                .is_err()
        );
        let row = serde_json::json!({"series_id":"7100000000000705","title":"work"});
        let data = serde_json::json!({
            "code":0,
            "data":[
                {"show_type":401,"video_data":vec![row.clone();51]},
                {"show_type":160,"video_data":vec![row;50]}
            ]
        });
        let too_many_rows = serde_json::to_vec(&data)?;
        assert!(
            protocol
                .parse_series_recommendations_response(200, &too_many_rows)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn recommendations_bounded_transport() -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let profile = fixture_device_profile()?;
        let client = HttpClient::new(Arc::new(FixtureServer), TransportLimits::default())?;
        let cancel = CancellationToken::default();
        let budget = RequestBudget::new(1);
        let request = protocol.build_series_recommendations_request(
            &profile,
            "7100000000000701",
            "9c858901-8a57-4791-81fe-4c455b099bc9",
            1_796_382_733_456,
            20,
        )?;
        let response = client.execute(&request, &cancel, &budget, RedirectPolicy::Deny)?;
        let parsed =
            protocol.parse_series_recommendations_response(response.status, &response.body)?;
        assert_eq!(parsed.cell_title, "Related works");
        assert_eq!(parsed.items.len(), 2);
        assert_eq!(budget.used(), 1);
        Ok(())
    }

    #[test]
    fn hot_search_preflights_nested_collection_limits() -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let too_many_rows = (0..21)
            .map(|index| serde_json::json!({"series_id":index+1,"title":"Work"}))
            .collect::<Vec<_>>();
        let too_many_boards = (0..21)
            .map(|_| serde_json::json!({"video_data":[]}))
            .collect::<Vec<_>>();
        let too_many_topics = (0..21)
            .map(|index| serde_json::json!({"topic_id":index+1,"title":"Topic"}))
            .collect::<Vec<_>>();
        let too_many_secondary = (0..21)
            .map(|index| serde_json::json!({"content":format!("heat-{index}")}))
            .collect::<Vec<_>>();
        let cases = [
            serde_json::json!([{"video_data":too_many_rows}]),
            serde_json::json!([{"cell_data":too_many_boards}]),
            serde_json::json!([{"cell_data":[{"video_topic":too_many_topics}]}]),
            serde_json::json!([{"cell_data":[{"video_topic":[{
                "topic_id":"1","title":"Topic","secondary_info_list":too_many_secondary
            }]}]}]),
            serde_json::json!([{"cell_data":[{"cell_data":[{"video_data":[]}]}]}]),
        ];
        for lynx in cases {
            let body = serde_json::json!({
                "code":"0",
                "data":[{"lynx_data":serde_json::to_string(&lynx)?}]
            });
            assert!(
                protocol
                    .parse_hot_search_response(200, &serde_json::to_vec(&body)?)
                    .is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn hot_search_accepts_exact_aggregate_row_limit() -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let cells = (0..20)
            .map(|_| {
                let rows = (0..20)
                    .map(|index| {
                        serde_json::json!({
                            "series_id":index+1,
                            "title":"Work"
                        })
                    })
                    .collect::<Vec<_>>();
                serde_json::json!({"video_data":rows})
            })
            .collect::<Vec<_>>();
        let body = serde_json::json!({
            "code":"0",
            "data":[{"lynx_data":serde_json::to_string(&cells)?}]
        });
        let parsed = protocol.parse_hot_search_response(200, &serde_json::to_vec(&body)?)?;
        assert_eq!(parsed.guesses.len(), 20);
        Ok(())
    }

    #[test]
    fn hot_search_rejects_aggregate_row_overflow() -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let make_outer = |count: usize| -> Result<serde_json::Value, Box<dyn std::error::Error>> {
            let cells = (0..count)
                .map(|_| {
                    let rows = (0..20)
                        .map(|index| {
                            serde_json::json!({
                                "series_id":index+1,
                                "title":"Work"
                            })
                        })
                        .collect::<Vec<_>>();
                    serde_json::json!({"video_data":rows})
                })
                .collect::<Vec<_>>();
            Ok(serde_json::json!({"lynx_data":serde_json::to_string(&cells)?}))
        };
        let body = serde_json::json!({
            "code":"0",
            "data":[make_outer(11)?,make_outer(10)?]
        });
        assert!(
            protocol
                .parse_hot_search_response(200, &serde_json::to_vec(&body)?)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn search_skips_malformed_mixed_cards_and_keeps_valid_results()
    -> Result<(), Box<dyn std::error::Error>> {
        let body = json!({
            "code": "0",
            "search_tabs": [{
                "tab_type": 11,
                "has_more": false,
                "data": [{
                    "video_data": [
                        {
                            "series_id_str": "1001",
                            "title": "广告卡",
                            "video_detail": null
                        },
                        {
                            "series_id_str": "1002",
                            "title": "字符串化短剧",
                            "video_detail": r#"{"series_title":"字符串化短剧","episode_cnt":12,"series_cover":"https://cover.invalid/string.heic"}"#
                        },
                        {
                            "series_id_str": "1003",
                            "title": "损坏的详情",
                            "video_detail": "{not-json"
                        },
                        {
                            "series_id_str": "1004",
                            "video_detail": {
                                "series_title": "有效短剧",
                                "episode_cnt": 8,
                                "series_cover": "https://cover.invalid/valid.heic"
                            }
                        },
                        {
                            "series_id_str": "1005",
                            "title": "缺少详情字段"
                        }
                    ]
                }]
            }]
        });
        let parsed = V103CatalogProtocol::default()
            .parse_search_response(200, &serde_json::to_vec(&body)?)?;
        let items = parsed
            .items
            .ok_or("expected an allocated search result list")?;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "1002");
        assert_eq!(items[0].title, "字符串化短剧");
        assert_eq!(items[0].episode_count, 12);
        assert_eq!(items[1].id, "1004");
        assert_eq!(items[1].title, "有效短剧");
        assert_eq!(items[1].episode_count, 8);
        Ok(())
    }

    #[test]
    fn search_skips_non_object_cards_and_non_object_nested_details()
    -> Result<(), Box<dyn std::error::Error>> {
        let body = json!({
            "code": "0",
            "search_tabs": [{
                "tab_type": 11,
                "has_more": false,
                "data": [{
                    "video_data": [
                        "not-an-object",
                        {
                            "series_id_str": "2001",
                            "title": "专题",
                            "video_detail": {
                                "video_detail_list": "not-an-array"
                            }
                        },
                        {
                            "series_id_str": "2002",
                            "title": "合集",
                            "video_detail": {
                                "video_detail_list": [null, {}, {"series_id_str":"2003","series_title":"嵌套短剧","episode_cnt":3}]
                            }
                        }
                    ]
                }]
            }]
        });
        let parsed = V103CatalogProtocol::default()
            .parse_search_response(200, &serde_json::to_vec(&body)?)?;
        let items = parsed
            .items
            .ok_or("expected an allocated search result list")?;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "2003");
        assert_eq!(items[0].title, "嵌套短剧");
        Ok(())
    }

    #[test]
    fn search_rejects_has_more_without_next_offset() {
        let body = br#"{"code":0,"search_tabs":[{"tab_type":11,"has_more":true,"data":[]}]}"#;
        assert!(
            V103CatalogProtocol::default()
                .parse_search_response(200, body)
                .is_err()
        );
    }

    #[test]
    fn new_releases_builder_parser_and_cursor_match_go_contract()
    -> Result<(), Box<dyn std::error::Error>> {
        let profile = fixture_device_profile()?;
        let protocol = V103CatalogProtocol::default();
        let request = protocol.build_new_releases_request(
            &profile,
            "20261204",
            0,
            "",
            1_796_382_733_456,
            129,
        )?;
        assert_eq!(request.method, "GET");
        assert!(request.signed);
        assert!(request.url.contains("/reading/user/subscribe/list/v1/?"));
        let ordered = [
            "order_experiment=descend",
            "offset=0",
            "target_date=20261204",
            "active_panel=5",
            "session_id=",
            "version=0",
            "gender_type=2",
            "tab_type=5",
            "filter_type=gender",
            "subscribe_list_opt=0",
            "tab_style=2",
            "need_calendar_schema=true",
            "user_is_login=0",
        ];
        let positions = ordered
            .iter()
            .map(|part| request.url.find(part))
            .collect::<Vec<_>>();
        assert!(positions.iter().all(Option::is_some));
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));

        let continuation = protocol.build_new_releases_request(
            &profile,
            "20261204",
            10,
            "release-session",
            1_796_382_733_456,
            130,
        )?;
        assert!(continuation.url.contains("offset=10"));
        assert!(continuation.url.contains("session_id=release-session"));
        assert!(
            protocol
                .build_new_releases_request(&profile, "20260230", 0, "", 1_796_382_733_456, 131,)
                .is_err()
        );
        assert!(
            protocol
                .build_new_releases_request(&profile, "20261204", 10, "", 1_796_382_733_456, 132,)
                .is_err()
        );

        let token =
            V103CatalogProtocol::encode_new_releases_cursor(10, "release-session", "20261204")?;
        assert!(token.starts_with("nr1."));
        assert_eq!(
            V103CatalogProtocol::decode_new_releases_cursor(&token)?,
            Some(("20261204".to_owned(), 10, "release-session".to_owned()))
        );
        assert_eq!(V103CatalogProtocol::decode_new_releases_cursor("")?, None);
        for invalid in ["wrong.prefix", "nr1.!", "nr1.A"] {
            assert!(V103CatalogProtocol::decode_new_releases_cursor(invalid).is_err());
        }
        assert!(
            V103CatalogProtocol::encode_new_releases_cursor(0, "release-session", "20261204")
                .is_err()
        );
        assert!(
            V103CatalogProtocol::encode_new_releases_cursor(10, "release-session", "20260230")
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn new_releases_response_matches_go_fields_and_wire_integer_forms()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let body = include_bytes!("../../../fixtures/m3/new_releases_response.json");
        let (page, next_offset, session) = protocol.parse_new_releases_response(200, body)?;
        assert_eq!(page.date, "20261204");
        assert_eq!(page.dates, ["20261204", "20261205"]);
        assert_eq!(page.items.len(), 2);
        assert!(page.has_more);
        assert!(page.cursor.is_empty());
        assert_eq!(next_offset, 10);
        assert_eq!(session, "release-session");

        let released = &page.items[0];
        assert_eq!(released.series_id, "7100000000000901");
        assert_eq!(released.title, "Released Work");
        assert_eq!(released.description, "description");
        assert_eq!(released.episode_count, 24);
        assert!(released.online);
        assert_eq!(released.heat, "热度 100");
        assert_eq!(released.categories, ["都市", "短剧"]);
        assert_eq!(released.cover_expires_at.as_str(), "2026-12-04T21:33:20Z");
        assert_eq!(released.publish_at.as_str(), "0001-01-01T00:00:00Z");

        let upcoming = &page.items[1];
        assert_eq!(upcoming.series_id, "7100000000000902");
        assert_eq!(upcoming.title, "Upcoming Work");
        assert!(!upcoming.online);
        assert_eq!(upcoming.heat, "预计上线");
        assert_eq!(upcoming.note, "预计12月5日上线");
        assert_eq!(upcoming.publish_at.as_str(), "2026-12-04T21:33:20Z");

        let expected: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m3/new_releases_expected.json"
        ))?;
        assert_eq!(serde_json::to_value(page)?, expected);
        Ok(())
    }

    #[test]
    fn new_releases_parser_rejects_invalid_shapes_and_unbounded_arrays()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        for (status, body) in [
            (503, "{}"),
            (200, "not-json"),
            (200, r#"{"code":13,"data":{}}"#),
            (200, r#"{"code":0,"data":{"next_offset":-1}}"#),
            (
                200,
                r#"{"code":0,"data":{"calendar_schema":{"default_date":"20260230"}}}"#,
            ),
            (
                200,
                r#"{"code":0,"data":{"subscribe_items":[{"is_online":true,"item_id":"7100000000000901","name":"Bad","cover":"javascript:alert(1)"}]}}"#,
            ),
            (
                200,
                r#"{"code":0,"data":{"subscribe_items":[{"is_online":"yes","item_id":"7100000000000901","name":"Bad"}]}}"#,
            ),
            (
                200,
                r#"{"code":0,"data":{"subscribe_items":[{"is_online":true,"item_id":"7100000000000901","name":"Bad","categories":[""]}]}}"#,
            ),
        ] {
            assert!(
                protocol
                    .parse_new_releases_response(status, body.as_bytes())
                    .is_err(),
                "accepted status={status} body={body}"
            );
        }

        let oversized_items = (0..51)
            .map(|index| {
                serde_json::json!({
                    "is_online": false,
                    "item_id": format!("7100000000001{index:03}"),
                    "name": "Upcoming"
                })
            })
            .collect::<Vec<_>>();
        let oversized_body = serde_json::to_vec(&serde_json::json!({
            "code": 0,
            "data": { "subscribe_items": oversized_items }
        }))?;
        assert!(
            protocol
                .parse_new_releases_response(200, &oversized_body)
                .is_err()
        );

        let oversized_dates = (0..32)
            .map(|_| serde_json::json!("20261204"))
            .collect::<Vec<_>>();
        let oversized_calendar = serde_json::to_vec(&serde_json::json!({
            "code": 0,
            "data": { "calendar_schema": { "date_list": oversized_dates } }
        }))?;
        assert!(
            protocol
                .parse_new_releases_response(200, &oversized_calendar)
                .is_err()
        );
        Ok(())
    }
}

impl V103CatalogProtocol {
    /// Resolves one of the fixed v1.0.3 bookmall tabs. Aliases are accepted
    /// only where the Go Core contract explicitly defines them.
    pub fn resolve_discover_channel(
        &self,
        name: &str,
    ) -> Result<CatalogDiscoverChannel, CoreError> {
        let channel = match name.trim() {
            "" | "推荐" | "recommend" => ("推荐", "-1", 16, "7"),
            "漫剧" | "motion" => ("漫剧", "36", 36, "7"),
            "真人剧" | "live" => ("真人剧", "39", 39, "7"),
            "找剧" => ("找剧", "8", 8, "0"),
            "首页真人剧" => ("首页真人剧", "38", 38, "0"),
            "首页漫剧" => ("首页漫剧", "32", 32, "0"),
            "电影" => ("电影", "14", 14, "0"),
            "听书" => ("听书", "5", 5, "0"),
            "小说" => ("小说", "2", 2, "0"),
            "社区" => ("社区", "33", 33, "10"),
            "漫画" => ("漫画", "9", 9, "0"),
            "大视听" => ("大视听", "19", 19, "0"),
            "经典" => ("经典", "11", 11, "0"),
            "知识" => ("知识", "12", 12, "0"),
            _ => return Err(invalid("catalog.discover.channel")),
        };
        Ok(CatalogDiscoverChannel {
            name: channel.0.to_owned(),
            request_tab: channel.1.to_owned(),
            response_tab: channel.2,
            bottom_tab: channel.3.to_owned(),
        })
    }

    fn validate_discover_channel(&self, channel: &CatalogDiscoverChannel) -> Result<(), CoreError> {
        let resolved = self.resolve_discover_channel(&channel.name)?;
        if &resolved != channel {
            return Err(invalid("catalog.discover.channel"));
        }
        Ok(())
    }

    /// Builds the signed initial bookmall tab request in legacy query order.
    pub fn build_discover_tab_request(
        &self,
        profile: &DeviceProfile,
        channel: &CatalogDiscoverChannel,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        self.validate_discover_channel(channel)?;
        let mut pairs = self.device_query_pairs(profile)?;
        pairs.extend([
            ("tab_type".to_owned(), channel.request_tab.clone()),
            ("offset".to_owned(), "0".to_owned()),
            ("client_req_type".to_owned(), "3".to_owned()),
            ("bottom_tab_type".to_owned(), channel.bottom_tab.clone()),
            ("bottom_tab_type_list".to_owned(), "7,0,1,2,3,4".to_owned()),
        ]);
        self.build_get(
            DISCOVER_TAB_PATH,
            pairs,
            profile,
            timestamp_ms,
            request_nonce,
        )
    }

    /// Builds the signed cell/change request for a validated service cursor.
    pub fn build_discover_cell_change_request(
        &self,
        profile: &DeviceProfile,
        continuation: &CatalogDiscoverContinuation,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        validate_discover_continuation(continuation, false)?;
        let mut pairs = self.device_query_pairs(profile)?;
        pairs.extend([
            ("cell_id".to_owned(), continuation.cell_id.clone()),
            ("offset".to_owned(), continuation.offset.to_string()),
            ("limit".to_owned(), "20".to_owned()),
            ("change_type".to_owned(), "0".to_owned()),
            ("tab_type".to_owned(), continuation.tab_type.clone()),
            ("show_type".to_owned(), continuation.show_type.clone()),
            ("client_req_type".to_owned(), "2".to_owned()),
            ("session_id".to_owned(), continuation.session_id.clone()),
        ]);
        if !continuation.client_template.is_empty() {
            pairs.push((
                "client_template".to_owned(),
                continuation.client_template.clone(),
            ));
        }
        self.build_get(
            DISCOVER_CELL_CHANGE_PATH,
            pairs,
            profile,
            timestamp_ms,
            request_nonce,
        )
    }

    /// Parses the selected bookmall tab, retaining the preloaded rows and an
    /// optional first cell continuation.
    pub fn parse_discover_tab_response(
        &self,
        status_code: u16,
        body: &[u8],
        channel: &CatalogDiscoverChannel,
    ) -> Result<CatalogDiscoverTab, CoreError> {
        check_response(status_code, body, "catalog.discover.tab")?;
        self.validate_discover_channel(channel)?;
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.discover.tab.decode"))?;
        if !root.is_object() {
            return Err(protocol("catalog.discover.tab.envelope"));
        }
        validate_discover_service_code(root.get("code"), "catalog.discover.tab.code")?;
        let data = match root.get("data") {
            None | Some(Value::Null) => None,
            Some(Value::Object(object)) => Some(object),
            _ => return Err(protocol("catalog.discover.tab.data")),
        };
        let tabs = object_list_limited(
            data.and_then(|object| object.get("tab_item")),
            DISCOVER_AUXILIARY_LIMIT,
            "catalog.discover.tab.items",
        )?;
        let mut result = CatalogDiscoverTab::default();
        for tab in tabs {
            let tab_type = discover_wire_integer(tab.get("tab_type"))?;
            if tab_type != channel.response_tab {
                continue;
            }
            result.has_more = bool_value(tab.get("has_more"), "catalog.discover.tab.has_more")?;
            let cells = tab.get("cell_data");
            let mut items = Vec::new();
            let mut aggregate = 0usize;
            preflight_discover_cells(cells, 0, &mut aggregate)?;
            let mut nodes = 0usize;
            parse_discover_cells(cells, &mut items, 0, &mut nodes)?;
            result.items = items;
            let session = wire_string(tab.get("session_id"))?;
            let template = wire_string(tab.get("client_template"))?;
            if !session.is_empty() {
                result.continuation =
                    find_discover_continuation(cells, &session, &template, channel.response_tab);
            }
            break;
        }
        Ok(result)
    }

    /// Parses one signed cell/change page, accepting the service's object or
    /// array collection forms and bounding recursive cell/media fan-out.
    pub fn parse_discover_cell_change_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<CatalogDiscoverChange, CoreError> {
        check_response(status_code, body, "catalog.discover.cell_change")?;
        let root: Value = serde_json::from_slice(body)
            .map_err(|_| protocol("catalog.discover.cell_change.decode"))?;
        if !root.is_object() {
            return Err(protocol("catalog.discover.cell_change.envelope"));
        }
        validate_discover_service_code(root.get("code"), "catalog.discover.cell_change.code")?;
        let data = match root.get("data") {
            None | Some(Value::Null) => None,
            Some(Value::Object(object)) => Some(object),
            _ => return Err(protocol("catalog.discover.cell_change.data")),
        };
        let next_offset = discover_wire_integer(data.and_then(|object| object.get("next_offset")))?;
        if next_offset < 0 || next_offset as usize > DISCOVER_OFFSET_LIMIT {
            return Err(protocol("catalog.discover.cell_change.offset"));
        }
        let session_id = wire_string(data.and_then(|object| object.get("session_id")))?;
        if session_id.len() > DISCOVER_SESSION_LIMIT || has_control_chars(&session_id) {
            return Err(protocol("catalog.discover.cell_change.session"));
        }
        let mut result = CatalogDiscoverChange {
            has_more: bool_value(
                data.and_then(|object| object.get("has_more")),
                "catalog.discover.cell_change.has_more",
            )?,
            next_offset: next_offset as usize,
            session_id,
            ..CatalogDiscoverChange::default()
        };
        let view = data.and_then(|object| object.get("cell_view"));
        let mut aggregate = 0usize;
        preflight_discover_cells(view, 0, &mut aggregate)?;
        let mut nodes = 0usize;
        parse_discover_cells(view, &mut result.items, 0, &mut nodes)?;
        if result.has_more && (result.next_offset == 0 || result.items.is_empty()) {
            result.has_more = false;
        }
        Ok(result)
    }

    /// Encodes Go Core's ordered exported-field JSON cursor and raw URL-safe
    /// Base64 token. This is opaque state, not a caller-managed offset.
    pub fn encode_discover_cursor(
        channel: &str,
        continuation: &CatalogDiscoverContinuation,
    ) -> Result<String, CoreError> {
        if channel.is_empty() || channel.len() > 64 || has_control_chars(channel) {
            return Err(invalid("catalog.discover.cursor.channel"));
        }
        validate_discover_continuation(continuation, true)
            .map_err(|_| invalid("catalog.discover.cursor"))?;
        let wire = DiscoverCursorWire {
            channel: channel.to_owned(),
            cell_id: continuation.cell_id.clone(),
            session_id: continuation.session_id.clone(),
            client_template: continuation.client_template.clone(),
            show_type: continuation.show_type.clone(),
            tab_type: continuation.tab_type.clone(),
            offset: continuation.offset,
        };
        let bytes =
            serde_json::to_vec(&wire).map_err(|_| protocol("catalog.discover.cursor.encode"))?;
        let token = format!("d1.{}", encode_url_safe_base64(&bytes));
        if token.len() > DISCOVER_CURSOR_LIMIT {
            return Err(invalid("catalog.discover.cursor.size"));
        }
        Ok(token)
    }

    /// Decodes a canonical, bounded discovery cursor and returns its channel
    /// binding and service-issued continuation.
    pub fn decode_discover_cursor(
        token: &str,
    ) -> Result<Option<(String, CatalogDiscoverContinuation)>, CoreError> {
        if token.is_empty() {
            return Ok(None);
        }
        if token.len() > DISCOVER_CURSOR_LIMIT {
            return Err(invalid("catalog.discover.cursor"));
        }
        let encoded = token
            .strip_prefix("d1.")
            .ok_or_else(|| invalid("catalog.discover.cursor"))?;
        let bytes = decode_url_safe_base64(encoded)
            .filter(|decoded| encode_url_safe_base64(decoded) == encoded)
            .ok_or_else(|| invalid("catalog.discover.cursor"))?;
        let cursor: DiscoverCursorWire =
            serde_json::from_slice(&bytes).map_err(|_| invalid("catalog.discover.cursor"))?;
        if cursor.channel.is_empty()
            || cursor.channel.len() > 64
            || has_control_chars(&cursor.channel)
        {
            return Err(invalid("catalog.discover.cursor"));
        }
        let continuation = CatalogDiscoverContinuation {
            cell_id: cursor.cell_id,
            session_id: cursor.session_id,
            client_template: cursor.client_template,
            show_type: cursor.show_type,
            tab_type: cursor.tab_type,
            offset: cursor.offset,
        };
        validate_discover_continuation(&continuation, true)
            .map_err(|_| invalid("catalog.discover.cursor"))?;
        Ok(Some((cursor.channel, continuation)))
    }

    /// Restores cursor-bound channel/continuation state and rejects an attempt
    /// to resume a feed with a different explicit channel.
    pub fn resolve_discover_options(
        &self,
        options: &CatalogDiscoverOptions,
    ) -> Result<CatalogDiscoverResolvedOptions, CoreError> {
        if options.channel.len() > 64
            || options.cursor.len() > DISCOVER_CURSOR_LIMIT
            || has_control_chars(&options.channel)
        {
            return Err(invalid("catalog.discover.options"));
        }
        let decoded = Self::decode_discover_cursor(&options.cursor)?;
        let channel_name = if options.channel.trim().is_empty() {
            decoded.as_ref().map_or("推荐", |(name, _)| name.as_str())
        } else {
            options.channel.trim()
        };
        let channel = self.resolve_discover_channel(channel_name)?;
        if decoded
            .as_ref()
            .is_some_and(|(name, _)| name != &channel.name)
        {
            return Err(invalid("catalog.discover.cursor_binding"));
        }
        Ok(CatalogDiscoverResolvedOptions {
            channel,
            continuation: decoded.map(|(_, continuation)| continuation),
        })
    }

    /// Merges the preloaded tab and cell-change rows using Go Core's first-row
    /// wins ID deduplication, then creates the next opaque cursor if needed.
    pub fn finish_discover_page(
        preloaded: &[CatalogItem],
        current: &CatalogDiscoverContinuation,
        change: &CatalogDiscoverChange,
        channel: &str,
    ) -> Result<CatalogPage, CoreError> {
        let items = merge_discover_items(preloaded, &change.items);
        let mut page = CatalogPage {
            items: Some(items),
            ..CatalogPage::default()
        };
        if !change.has_more {
            return Ok(page);
        }
        if change.items.is_empty()
            || change.next_offset <= current.offset
            || change.next_offset > DISCOVER_OFFSET_LIMIT
        {
            return Err(protocol("catalog.discover.next_offset"));
        }
        let mut next = current.clone();
        next.offset = change.next_offset;
        if !change.session_id.is_empty() {
            next.session_id = change.session_id.clone();
        }
        page.cursor = Self::encode_discover_cursor(channel, &next)?;
        page.has_more = true;
        Ok(page)
    }
}

fn validate_discover_service_code(value: Option<&Value>, op: &str) -> Result<(), CoreError> {
    let code = wire_string(value)?;
    if !code.is_empty() && code != "0" {
        return Err(protocol(op));
    }
    Ok(())
}

fn discover_wire_integer(value: Option<&Value>) -> Result<i64, CoreError> {
    let text = wire_string(value)?;
    if text.is_empty() {
        return Ok(0);
    }
    text.parse::<i64>()
        .map_err(|_| protocol("catalog.discover.integer"))
}

fn valid_discover_type_code(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 8
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && value.parse::<u32>().is_ok_and(|number| number > 0)
}

fn validate_discover_continuation(
    continuation: &CatalogDiscoverContinuation,
    require_positive_offset: bool,
) -> Result<(), CoreError> {
    if !valid_catalog_series_id(&continuation.cell_id)
        || !valid_discover_type_code(&continuation.tab_type)
        || !valid_discover_type_code(&continuation.show_type)
        || continuation.offset > DISCOVER_OFFSET_LIMIT
        || (require_positive_offset && continuation.offset == 0)
        || continuation.session_id.is_empty()
        || continuation.session_id.len() > DISCOVER_SESSION_LIMIT
        || has_control_chars(&continuation.session_id)
        || continuation.client_template.len() > 32
        || has_control_chars(&continuation.client_template)
    {
        return Err(invalid("catalog.discover.continuation"));
    }
    Ok(())
}

fn discover_add_aggregate(aggregate: &mut usize, count: usize, op: &str) -> Result<(), CoreError> {
    if count > DISCOVER_AGGREGATE_LIMIT.saturating_sub(*aggregate) {
        return Err(protocol(op));
    }
    *aggregate += count;
    Ok(())
}

fn discover_array_objects<'a>(
    value: Option<&'a Value>,
    op: &str,
) -> Result<Vec<&'a Value>, CoreError> {
    let rows = match value {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(rows)) if rows.len() <= DISCOVER_AUXILIARY_LIMIT => rows,
        _ => return Err(protocol(op)),
    };
    if rows.iter().any(|row| !row.is_object()) {
        return Err(protocol(op));
    }
    Ok(rows.iter().collect())
}

fn preflight_discover_cells(
    value: Option<&Value>,
    depth: usize,
    aggregate: &mut usize,
) -> Result<(), CoreError> {
    if depth > DISCOVER_DEPTH_LIMIT {
        return Err(protocol("catalog.discover.depth"));
    }
    let rows = object_list_limited(value, DISCOVER_AUXILIARY_LIMIT, "catalog.discover.cells")?;
    discover_add_aggregate(aggregate, rows.len(), "catalog.discover.aggregate")?;
    for cell in rows {
        for (field, label) in [
            ("video_data", "catalog.discover.aggregate_video"),
            ("book_data", "catalog.discover.aggregate_book"),
        ] {
            let children = object_list_limited(
                cell.get(field),
                DISCOVER_AUXILIARY_LIMIT,
                "catalog.discover.media",
            )?;
            discover_add_aggregate(aggregate, children.len(), label)?;
            if field == "video_data" {
                for video in children {
                    let detail = match video.get("video_detail") {
                        None | Some(Value::Null) => None,
                        Some(Value::Object(object)) => Some(object),
                        _ => return Err(protocol("catalog.discover.video_detail")),
                    };
                    if let Some(detail) = detail {
                        // The episode list can contain thousands of entries. Discover cards
                        // only need its count/first cover; never walk or budget the full list.
                        let entries = discover_array_objects(
                            detail.get("video_detail_list"),
                            "catalog.discover.video_nested",
                        )?;
                        discover_add_aggregate(
                            aggregate,
                            entries.len(),
                            "catalog.discover.aggregate_video_nested",
                        )?;
                    }
                }
            }
        }
        preflight_discover_cells(cell.get("cell_data"), depth + 1, aggregate)?;
    }
    Ok(())
}

fn parse_discover_cells(
    value: Option<&Value>,
    output: &mut Vec<CatalogItem>,
    depth: usize,
    nodes: &mut usize,
) -> Result<(), CoreError> {
    if depth > DISCOVER_DEPTH_LIMIT {
        return Err(protocol("catalog.discover.depth"));
    }
    let rows = object_list_limited(value, DISCOVER_AUXILIARY_LIMIT, "catalog.discover.cells")?;
    for cell in rows {
        *nodes = nodes.saturating_add(1);
        if *nodes > DISCOVER_AGGREGATE_LIMIT {
            return Err(protocol("catalog.discover.nodes"));
        }
        let videos = object_list_limited(
            cell.get("video_data"),
            DISCOVER_AUXILIARY_LIMIT,
            "catalog.discover.video_data",
        )?;
        for video in videos {
            append_discover_video(video, output)?;
        }
        if let Some(raw_detail) = cell.get("video_detail") {
            if !raw_detail.is_null() {
                let detail = raw_detail
                    .as_object()
                    .ok_or_else(|| protocol("catalog.discover.cell_video_detail"))?;
                for card in discover_array_objects(
                    detail.get("video_detail_list"),
                    "catalog.discover.cell_cards",
                )? {
                    append_discover_card(card, output)?;
                }
            }
        }
        let books = object_list_limited(
            cell.get("book_data"),
            DISCOVER_AUXILIARY_LIMIT,
            "catalog.discover.book_data",
        )?;
        for book in books {
            append_discover_book(book, output)?;
        }
        parse_discover_cells(cell.get("cell_data"), output, depth + 1, nodes)?;
        if output.len() > DISCOVER_ITEM_LIMIT {
            return Err(protocol("catalog.discover.item_limit"));
        }
    }
    Ok(())
}

fn append_discover_video(video: &Value, output: &mut Vec<CatalogItem>) -> Result<(), CoreError> {
    let object = video
        .as_object()
        .ok_or_else(|| protocol("catalog.discover.video"))?;
    let detail = match object.get("video_detail") {
        None | Some(Value::Null) => None,
        Some(Value::Object(detail)) => Some(detail),
        _ => return Err(protocol("catalog.discover.video_detail")),
    };
    let detail_video_list = match detail.and_then(|detail| detail.get("video_list")) {
        None | Some(Value::Null) => None,
        Some(Value::Array(entries)) => Some(entries.as_slice()),
        _ => return Err(protocol("catalog.discover.video_list")),
    };
    let detail_cards = discover_array_objects(
        detail.and_then(|detail| detail.get("video_detail_list")),
        "catalog.discover.video_cards",
    )?;
    let id = preferred_wire_string(object.get("series_id_str"), object.get("series_id"))?;
    let title = preferred_text(
        detail.and_then(|detail| detail.get("series_title")),
        object.get("title"),
        "catalog.discover.video_title",
    )?
    .trim()
    .to_owned();
    let cover = preferred_text(
        detail.and_then(|detail| detail.get("series_cover")),
        object.get("cover"),
        "catalog.discover.video_cover",
    )?;
    let cover = if cover.trim().is_empty() {
        detail_video_list
            .and_then(|entries| entries.first())
            .and_then(Value::as_object)
            .and_then(|episode| {
                episode
                    .get("cover")
                    .or_else(|| episode.get("episode_cover"))
            })
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    } else {
        cover
    };
    let intro = strict_optional_text(
        detail.and_then(|detail| detail.get("series_intro")),
        "catalog.discover.video_intro",
    )?
    .trim()
    .to_owned();
    let detail_count = discover_wire_integer(detail.and_then(|detail| detail.get("episode_cnt")))?;
    let mut episode_count = detail_count;
    if episode_count == 0 {
        episode_count = i64::try_from(
            detail_video_list
                .map(|entries| entries.len())
                .unwrap_or_default(),
        )
        .map_err(|_| protocol("catalog.discover.integer"))?;
    }
    if episode_count == 0 {
        episode_count = discover_wire_integer(object.get("episode_cnt"))?;
    }
    if !id.is_empty() && !title.is_empty() {
        output.push(CatalogItem {
            id,
            title,
            description: intro,
            cover_expires_at: cover_expiry(&cover).unwrap_or_default(),
            cover_url: cover,
            episode_count,
        });
    }
    for card in detail_cards {
        append_discover_card(card, output)?;
    }
    Ok(())
}

fn append_discover_card(card: &Value, output: &mut Vec<CatalogItem>) -> Result<(), CoreError> {
    let object = card
        .as_object()
        .ok_or_else(|| protocol("catalog.discover.card"))?;
    let id = preferred_wire_string(object.get("series_id_str"), object.get("series_id"))?;
    let title = strict_optional_text(object.get("series_title"), "catalog.discover.card_title")?
        .trim()
        .to_owned();
    if id.is_empty() || title.is_empty() {
        return Ok(());
    }
    let episode_count = discover_wire_integer(object.get("episode_cnt"))?;
    let cover = strict_optional_text(object.get("series_cover"), "catalog.discover.card_cover")?;
    output.push(CatalogItem {
        id,
        title,
        description: strict_optional_text(
            object.get("series_intro"),
            "catalog.discover.card_intro",
        )?
        .trim()
        .to_owned(),
        cover_expires_at: cover_expiry(&cover).unwrap_or_default(),
        cover_url: cover,
        episode_count,
    });
    Ok(())
}

fn append_discover_book(book: &Value, output: &mut Vec<CatalogItem>) -> Result<(), CoreError> {
    let object = book
        .as_object()
        .ok_or_else(|| protocol("catalog.discover.book"))?;
    let id = wire_string(object.get("book_id"))?;
    let title = strict_optional_text(object.get("book_name"), "catalog.discover.book_title")?
        .trim()
        .to_owned();
    if id.is_empty() || title.is_empty() {
        return Ok(());
    }
    let episode_count = discover_wire_integer(object.get("serial_count"))?;
    let cover = strict_optional_text(object.get("thumb_url"), "catalog.discover.book_cover")?;
    output.push(CatalogItem {
        id,
        title,
        description: strict_optional_text(
            object.get("abstract"),
            "catalog.discover.book_description",
        )?
        .trim()
        .to_owned(),
        cover_expires_at: cover_expiry(&cover).unwrap_or_default(),
        cover_url: cover,
        episode_count,
    });
    Ok(())
}

fn find_discover_continuation(
    value: Option<&Value>,
    session_id: &str,
    client_template: &str,
    tab_type: i64,
) -> Option<CatalogDiscoverContinuation> {
    let cells = object_list_limited(
        value,
        DISCOVER_AUXILIARY_LIMIT,
        "catalog.discover.continuation_cells",
    )
    .ok()?;
    let mut fallback = None;
    for cell in cells {
        let Some(object) = cell.as_object() else {
            continue;
        };
        let Ok(cell_id) = preferred_wire_string(object.get("cell_id_str"), object.get("cell_id"))
        else {
            continue;
        };
        if !valid_catalog_series_id(&cell_id) {
            continue;
        }
        let Ok(show_type) = discover_wire_integer(object.get("show_type")) else {
            continue;
        };
        if show_type <= 0 {
            continue;
        }
        let candidate = CatalogDiscoverContinuation {
            cell_id,
            session_id: session_id.to_owned(),
            client_template: client_template.to_owned(),
            show_type: show_type.to_string(),
            tab_type: tab_type.to_string(),
            offset: 0,
        };
        let nested = object_list_limited(
            object.get("cell_data"),
            DISCOVER_AUXILIARY_LIMIT,
            "catalog.discover.continuation_nested",
        )
        .ok();
        if nested.is_some_and(|rows| !rows.is_empty()) {
            return Some(candidate);
        }
        if fallback.is_none() {
            fallback = Some(candidate);
        }
    }
    fallback
}

fn merge_discover_items(base: &[CatalogItem], extra: &[CatalogItem]) -> Vec<CatalogItem> {
    let mut seen = HashSet::new();
    let mut items = Vec::with_capacity((base.len() + extra.len()).min(DISCOVER_ITEM_LIMIT));
    for item in base.iter().chain(extra.iter()) {
        if item.id.is_empty() || item.title.is_empty() || !seen.insert(item.id.clone()) {
            continue;
        }
        items.push(item.clone());
        if items.len() >= DISCOVER_ITEM_LIMIT {
            break;
        }
    }
    items
}

#[cfg(test)]
mod category_tests {
    use super::{
        CATEGORY_FILTER_OPTION_LIMIT, CATEGORY_ITEM_LIMIT, CatalogCategoryLandingCursor,
        CatalogCategoryLandingOptions, CatalogCategoryLandingRequestOptions, V103CatalogProtocol,
    };
    use std::collections::BTreeMap;

    use core_model::DeviceProfile;

    fn profile() -> Result<DeviceProfile, Box<dyn std::error::Error>> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/m3/registered_device_profile.json"
        );
        Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
    }

    fn filters() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("book_status".to_owned(), "0".to_owned()),
            ("sort_by".to_owned(), "76".to_owned()),
            ("sub_category".to_owned(), "515".to_owned()),
            ("word_type".to_owned(), "1".to_owned()),
        ])
    }

    #[test]
    fn category_requests_match_go_order_and_filter_mapping()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let profile = profile()?;
        let front =
            protocol.build_category_front_request(&profile, "68", 1_796_382_733_456, 201)?;
        assert!(front.signed);
        assert!(
            front
                .url
                .contains("/reading/bookapi/new_category/front/v1/?")
        );
        let front_order = ["category_id=68", "count=20", "offset=0", "user_is_login=0"];
        let positions = front_order
            .iter()
            .map(|part| front.url.find(part))
            .collect::<Vec<_>>();
        assert!(positions.iter().all(Option::is_some));
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));

        let landing_options = CatalogCategoryLandingRequestOptions {
            tab: "1".to_owned(),
            filters: filters(),
            offset: 20,
        };
        let landing = protocol.build_category_landing_request(
            &profile,
            "68",
            &landing_options,
            1_796_382_733_456,
            202,
        )?;
        assert!(landing.signed);
        assert!(
            landing
                .url
                .contains("/reading/bookapi/new_category/landing/v1/?")
        );
        let order = [
            "category_id=68",
            "query_gender=1",
            "book_status=0",
            "sort_by=76",
            "sub_category_id=515",
            "word_number=1",
            "count=20",
            "offset=20",
            "user_is_login=0",
        ];
        let positions = order
            .iter()
            .map(|part| landing.url.find(part))
            .collect::<Vec<_>>();
        assert!(positions.iter().all(Option::is_some));
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        for wrong in ["sub_category=", "word_type="] {
            assert!(!landing.url.contains(wrong));
        }

        let all_tab_options = CatalogCategoryLandingRequestOptions {
            tab: "8".to_owned(),
            filters: BTreeMap::new(),
            offset: 0,
        };
        let all_tab = protocol.build_category_landing_request(
            &profile,
            "68",
            &all_tab_options,
            1_796_382_733_456,
            203,
        )?;
        assert!(!all_tab.url.contains("query_gender="));
        assert!(
            protocol
                .build_category_landing_request(
                    &profile,
                    "0",
                    &all_tab_options,
                    1_796_382_733_456,
                    204,
                )
                .is_err()
        );
        let invalid_tab_options = CatalogCategoryLandingRequestOptions {
            tab: "2".to_owned(),
            ..all_tab_options.clone()
        };
        assert!(
            protocol
                .build_category_landing_request(
                    &profile,
                    "68",
                    &invalid_tab_options,
                    1_796_382_733_456,
                    205,
                )
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn category_golden_fixtures_match_go_wire_semantics() -> Result<(), Box<dyn std::error::Error>>
    {
        let protocol = V103CatalogProtocol::default();
        let front = protocol.parse_category_front_response(
            200,
            include_bytes!("../../../fixtures/m3/category_front_response.json"),
        )?;
        let front_expected: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m3/category_front_expected.json"
        ))?;
        assert_eq!(serde_json::to_value(front)?, front_expected);

        let (landing, offset) = protocol.parse_category_landing_response(
            200,
            include_bytes!("../../../fixtures/m3/category_landing_response.json"),
        )?;
        let landing_expected: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m3/category_landing_expected.json"
        ))?;
        assert_eq!(offset, 20);
        assert_eq!(serde_json::to_value(landing)?, landing_expected);
        Ok(())
    }

    #[test]
    fn category_cursor_is_canonical_and_binds_category_tab_filters_and_offset()
    -> Result<(), Box<dyn std::error::Error>> {
        let filters = filters();
        let token = V103CatalogProtocol::encode_category_landing_cursor("68", "1", &filters, 20)?;
        assert!(token.starts_with("cat1."));
        assert_eq!(
            V103CatalogProtocol::decode_category_landing_cursor(&token)?,
            Some(CatalogCategoryLandingCursor {
                category_id: "68".to_owned(),
                tab: "1".to_owned(),
                filters: filters.clone(),
                offset: 20,
            })
        );
        assert_eq!(
            V103CatalogProtocol::decode_category_landing_cursor("")?,
            None
        );

        let resolved = V103CatalogProtocol::resolve_category_landing_options(
            "68",
            &CatalogCategoryLandingOptions {
                cursor: token.clone(),
                ..CatalogCategoryLandingOptions::default()
            },
        )?;
        assert_eq!(
            resolved,
            CatalogCategoryLandingRequestOptions {
                tab: "1".to_owned(),
                filters: filters.clone(),
                offset: 20,
            }
        );

        let same_explicit = V103CatalogProtocol::resolve_category_landing_options(
            "68",
            &CatalogCategoryLandingOptions {
                tab: "1".to_owned(),
                filters: filters.clone(),
                cursor: token.clone(),
            },
        )?;
        assert_eq!(same_explicit, resolved);
        assert!(
            V103CatalogProtocol::resolve_category_landing_options(
                "69",
                &CatalogCategoryLandingOptions {
                    cursor: token.clone(),
                    ..CatalogCategoryLandingOptions::default()
                },
            )
            .is_err()
        );
        assert!(
            V103CatalogProtocol::resolve_category_landing_options(
                "68",
                &CatalogCategoryLandingOptions {
                    tab: "0".to_owned(),
                    cursor: token.clone(),
                    ..CatalogCategoryLandingOptions::default()
                },
            )
            .is_err()
        );
        let mut different_filters = BTreeMap::new();
        different_filters.insert("book_status".to_owned(), "1".to_owned());
        assert!(
            V103CatalogProtocol::resolve_category_landing_options(
                "68",
                &CatalogCategoryLandingOptions {
                    filters: different_filters,
                    cursor: token.clone(),
                    ..CatalogCategoryLandingOptions::default()
                },
            )
            .is_err()
        );

        for invalid in ["wrong.prefix", "cat1.!", "cat1.A", "cat1.eyJ2IjoyfQ"] {
            assert!(V103CatalogProtocol::decode_category_landing_cursor(invalid).is_err());
        }
        assert!(
            V103CatalogProtocol::encode_category_landing_cursor("68", "1", &filters, 0).is_err()
        );
        assert!(
            V103CatalogProtocol::encode_category_landing_cursor("68", "2", &filters, 20).is_err()
        );
        Ok(())
    }

    #[test]
    fn category_parsers_reject_invalid_shapes_and_unbounded_collections()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        for (status, body) in [
            (503, "{}".to_owned()),
            (200, "not-json".to_owned()),
            (200, r#"{"code":13,"data":{}}"#.to_owned()),
            (
                200,
                r#"{"code":0,"data":{"offset":-1}}"#.to_owned(),
            ),
            (
                200,
                r#"{"code":0,"data":{"book_info":[{"book_id":"7100000000000101","book_name":"Bad","word_number":-1}]}}"#.to_owned(),
            ),
            (
                200,
                r#"{"code":0,"data":{"book_info":[{"book_id":"7100000000000101","book_name":"Bad","thumb_url":"javascript:alert(1)"}]}}"#.to_owned(),
            ),
        ] {
            assert!(
                protocol
                    .parse_category_landing_response(status, body.as_bytes())
                    .is_err(),
                "accepted category body {body}"
            );
        }
        assert!(protocol
            .parse_category_front_response(200, br#"{"code":0,"data":{"category_tab_config":{"default_tab":8,"tab_name_list":["All"],"tab_type_list":[null]}}}"#)
            .is_err());
        assert!(protocol
            .parse_category_front_response(
                200,
                br#"{"code":0,"data":{"category_tab_config":{"default_tab":-1,"tab_name_list":["All"],"tab_type_list":[8]}}}"#,
            )
            .is_err());
        assert!(protocol
            .parse_category_front_response(
                200,
                br#"{"code":0,"data":{"category_tab_config":{"default_tab":8,"tab_name_list":["All","Again"],"tab_type_list":[8,8]}}}"#,
            )
            .is_err());

        let oversized_books = (0..=CATEGORY_ITEM_LIMIT)
            .map(|index| {
                serde_json::json!({
                    "book_id": format!("7100000000000{index:04}"),
                    "book_name": "Book"
                })
            })
            .collect::<Vec<_>>();
        let oversized = serde_json::json!({
            "code": 0,
            "data": { "book_info": oversized_books }
        });
        assert!(
            protocol
                .parse_category_landing_response(200, &serde_json::to_vec(&oversized)?)
                .is_err()
        );

        let oversized_options = (0..=CATEGORY_FILTER_OPTION_LIMIT)
            .map(|index| serde_json::json!({"name":"Option","value":index.to_string()}))
            .collect::<Vec<_>>();
        let oversized_rules = serde_json::json!({
            "code": 0,
            "data": { "rule": { "book_status": oversized_options } }
        });
        assert!(
            protocol
                .parse_category_landing_response(200, &serde_json::to_vec(&oversized_rules)?)
                .is_err()
        );

        let too_many_tabs = serde_json::json!({
            "code": 0,
            "data": {
                "category_tab_config": {
                    "default_tab": 8,
                    "tab_name_list": (0..11).map(|i| format!("Tab {i}")).collect::<Vec<_>>(),
                    "tab_type_list": (0..11).map(|i| i.to_string()).collect::<Vec<_>>()
                }
            }
        });
        assert!(
            protocol
                .parse_category_front_response(200, &serde_json::to_vec(&too_many_tabs)?)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn category_filter_normalization_enforces_known_keys_and_bounds()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let profile = profile()?;

        let mut unknown = BTreeMap::new();
        unknown.insert("unknown".to_owned(), "x".to_owned());
        let unknown_options = CatalogCategoryLandingRequestOptions {
            tab: "8".to_owned(),
            filters: unknown,
            offset: 0,
        };
        assert!(
            protocol
                .build_category_landing_request(
                    &profile,
                    "68",
                    &unknown_options,
                    1_796_382_733_456,
                    206,
                )
                .is_err()
        );

        let mut control = BTreeMap::new();
        control.insert("sort_by".to_owned(), "1\n2".to_owned());
        let control_options = CatalogCategoryLandingRequestOptions {
            tab: "8".to_owned(),
            filters: control,
            offset: 0,
        };
        assert!(
            protocol
                .build_category_landing_request(
                    &profile,
                    "68",
                    &control_options,
                    1_796_382_733_456,
                    207,
                )
                .is_err()
        );

        let mut oversized = BTreeMap::new();
        for key in ["book_status", "sort_by", "sub_category", "word_type"] {
            oversized.insert(key.to_owned(), "x".repeat(129));
        }
        let oversized_options = CatalogCategoryLandingRequestOptions {
            tab: "8".to_owned(),
            filters: oversized,
            offset: 0,
        };
        assert!(
            protocol
                .build_category_landing_request(
                    &profile,
                    "68",
                    &oversized_options,
                    1_796_382_733_456,
                    208,
                )
                .is_err()
        );
        Ok(())
    }
}

impl V103CatalogProtocol {
    /// Builds the classic rank-groups request from the fixed "经典" BookMall tab.
    pub fn build_rank_groups_request(
        &self,
        profile: &DeviceProfile,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        let channel = self.resolve_discover_channel("经典")?;
        self.build_discover_tab_request(profile, &channel, timestamp_ms, request_nonce)
    }

    /// Parses rank_algo_list groups from the nested classic BookMall response.
    /// The whole bounded JSON tree is preflighted before retaining first-seen group IDs.
    /// Limits are sized for the endpoint's 8 MiB response bound, not just tiny fixtures.
    pub fn parse_rank_groups_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<Vec<CatalogRankGroup>, CoreError> {
        check_response(status_code, body, "catalog.rank_groups.parse")?;
        let envelope: RankGroupsCodeEnvelope =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.rank_groups.decode"))?;
        let code = wire_string(envelope.code.as_ref())?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.rank_groups.service_code"));
        }
        preflight_rank_groups_tree(body)?;
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.rank_groups.decode"))?;
        if !root.is_object() {
            return Err(protocol("catalog.rank_groups.envelope"));
        }
        let mut groups = Vec::with_capacity(8);
        let mut seen = HashSet::new();
        collect_rank_groups(&root, 0, &mut seen, &mut groups)?;
        Ok(groups)
    }

    /// Builds the classic ranking cell-change request, retaining the legacy
    /// parameter order and fixed show/tab/change/client values.
    pub fn build_rank_rows_request(
        &self,
        profile: &DeviceProfile,
        options: &CatalogRankRowsOptions,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        if options.offset < 0 || options.offset > RANK_OFFSET_LIMIT || timestamp_ms == 0 {
            return Err(invalid("catalog.rank_rows.request"));
        }
        let cell_id = if options.cell_id.trim().is_empty() {
            RANK_DEFAULT_CELL_ID
        } else {
            options.cell_id.as_str()
        };
        if !valid_catalog_series_id(cell_id) || has_control_chars(cell_id) {
            return Err(invalid("catalog.rank_rows.cell_id"));
        }
        let mut pairs = self.device_query_pairs(profile)?;
        pairs.extend([
            ("cell_id".to_owned(), cell_id.to_owned()),
            ("show_type".to_owned(), "169".to_owned()),
            ("offset".to_owned(), options.offset.to_string()),
            ("limit".to_owned(), "20".to_owned()),
            ("change_type".to_owned(), "1".to_owned()),
            ("tab_type".to_owned(), "11".to_owned()),
            ("client_req_type".to_owned(), "3".to_owned()),
            ("user_is_login".to_owned(), "0".to_owned()),
        ]);
        self.build_get(
            DISCOVER_CELL_CHANGE_PATH,
            pairs,
            profile,
            timestamp_ms,
            request_nonce,
        )
    }

    /// Parses one classic ranking page, deriving missing/null next_offset from
    /// the raw response row count just as Go Core does.
    pub fn parse_rank_rows_response(
        &self,
        status_code: u16,
        body: &[u8],
        current_offset: i64,
    ) -> Result<CatalogRankPage, CoreError> {
        check_response(status_code, body, "catalog.rank_rows.parse")?;
        if !(0..=RANK_OFFSET_LIMIT).contains(&current_offset) {
            return Err(invalid("catalog.rank_rows.offset"));
        }
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.rank_rows.decode"))?;
        if !root.is_object() {
            return Err(protocol("catalog.rank_rows.envelope"));
        }
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.rank_rows.service_code"));
        }
        let data = match root.get("data") {
            None | Some(Value::Null) => None,
            Some(Value::Object(object)) => Some(object),
            _ => return Err(protocol("catalog.rank_rows.data")),
        };
        let has_more = bool_value(
            data.and_then(|object| object.get("has_more")),
            "catalog.rank_rows.has_more",
        )?;
        let raw_next_offset = data.and_then(|object| object.get("next_offset"));
        let next_offset_missing = raw_next_offset.is_none_or(Value::is_null);
        let mut next_offset = if next_offset_missing {
            0
        } else {
            parse_rank_integer(raw_next_offset, "catalog.rank_rows.next_offset")?
        };
        if !(0..=RANK_OFFSET_LIMIT).contains(&next_offset) {
            return Err(protocol("catalog.rank_rows.next_offset"));
        }

        let cell_view = match data.and_then(|object| object.get("cell_view")) {
            None | Some(Value::Null) => None,
            Some(Value::Object(object)) => Some(object),
            _ => return Err(protocol("catalog.rank_rows.cell_view")),
        };
        let raw_rows = object_list_limited(
            cell_view.and_then(|object| object.get("book_data")),
            RANK_ITEM_LIMIT,
            "catalog.rank_rows.book_data",
        )?;
        let mut items = Vec::with_capacity(raw_rows.len());
        for row in &raw_rows {
            let object = row
                .as_object()
                .ok_or_else(|| protocol("catalog.rank_rows.book"))?;
            let id = wire_string(object.get("book_id"))?;
            let title = strict_optional_text(object.get("book_name"), "catalog.rank_rows.title")?
                .trim()
                .to_owned();
            let author = strict_optional_text(object.get("author"), "catalog.rank_rows.author")?;
            let cover_url =
                strict_optional_text(object.get("thumb_url"), "catalog.rank_rows.cover")?;
            let rank_score = wire_string(object.get("rank_score"))?;
            if id.is_empty() || title.is_empty() {
                continue;
            }
            if id.len() > 64
                || has_control_chars(&id)
                || title.len() > 512
                || has_control_chars(&title)
                || author.len() > 256
                || has_control_chars(&author)
                || cover_url.len() > 4096
                || has_control_chars(&cover_url)
                || rank_score.len() > 128
                || has_control_chars(&rank_score)
            {
                return Err(protocol("catalog.rank_rows.book_fields"));
            }
            let rank = rank_from_recommendation(object.get("recommend_info"));
            items.push(CatalogRankItem {
                id,
                title,
                author: author.trim().to_owned(),
                cover_url,
                rank,
                rank_score,
            });
            if items.len() > RANK_ITEM_LIMIT {
                return Err(protocol("catalog.rank_rows.item_limit"));
            }
        }

        if has_more {
            if items.is_empty() {
                return Err(protocol("catalog.rank_rows.next_offset"));
            }
            if next_offset_missing {
                let raw_count = i64::try_from(raw_rows.len())
                    .map_err(|_| protocol("catalog.rank_rows.next_offset"))?;
                next_offset = current_offset
                    .checked_add(raw_count)
                    .filter(|value| *value <= RANK_OFFSET_LIMIT)
                    .ok_or_else(|| protocol("catalog.rank_rows.next_offset"))?;
            }
            if next_offset <= current_offset || next_offset > RANK_OFFSET_LIMIT {
                return Err(protocol("catalog.rank_rows.next_offset"));
            }
        } else {
            next_offset = 0;
        }
        Ok(CatalogRankPage {
            items,
            has_more,
            next_offset,
        })
    }
}

fn is_false(v: &bool) -> bool {
    !*v
}
fn valid_short_rank_selector(v: &str) -> bool {
    (1..=128).contains(&v.len())
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
fn short_rank_digits(v: &str) -> bool {
    !v.is_empty() && v.len() <= 25 && v.bytes().all(|b| b.is_ascii_digit())
}
fn short_rank_wire_string(v: Option<&Value>) -> Result<String, CoreError> {
    match v {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.trim().to_owned()),
        Some(Value::Number(n)) => Ok(n.to_string()),
        _ => Err(protocol("catalog.short_rank.wire_string")),
    }
}
fn short_rank_wire_integer(v: Option<&Value>, op: &str) -> Result<i64, CoreError> {
    let s = short_rank_wire_string(v)?;
    if s.is_empty() {
        return Ok(0);
    }
    s.parse::<i64>().map_err(|_| protocol(op))
}
fn short_rank_optional_text(v: Option<&Value>, op: &str) -> Result<String, CoreError> {
    match v {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(protocol(op)),
    }
}
fn short_rank_bool(v: Option<&Value>, op: &str) -> Result<bool, CoreError> {
    match v {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(protocol(op)),
    }
}
fn short_rank_optional_nested_text(
    v: Option<&Value>,
    key: &str,
    op: &str,
) -> Result<String, CoreError> {
    let o = match v {
        None | Some(Value::Null) => None,
        Some(Value::Object(o)) => Some(o),
        _ => return Err(protocol(op)),
    };
    short_rank_optional_text(o.and_then(|v| v.get(key)), op)
}
fn short_rank_array<'a>(
    v: Option<&'a Value>,
    limit: usize,
    op: &str,
) -> Result<Vec<&'a Value>, CoreError> {
    match v {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) if a.len() <= limit => Ok(a.iter().collect()),
        _ => Err(protocol(op)),
    }
}
fn parse_short_rank_recommendation(v: Option<&Value>) -> Result<i64, CoreError> {
    let Some(v) = v else {
        return Ok(0);
    };
    if v.is_null() {
        return Ok(0);
    }
    let parsed;
    let o = if let Some(encoded) = v.as_str() {
        parsed = serde_json::from_str::<Value>(encoded)
            .map_err(|_| protocol("catalog.short_rank.recommendation"))?;
        parsed.as_object()
    } else {
        v.as_object()
    };
    let Some(o) = o else {
        return Err(protocol("catalog.short_rank.recommendation"));
    };
    short_rank_wire_integer(o.get("rank"), "catalog.short_rank.rank")
}
fn validate_short_rank_cursor(
    c: &CatalogShortRankCursor,
    continuation: bool,
) -> Result<(), CoreError> {
    if c.version != 1
        || c.offset > SHORT_RANK_OFFSET_LIMIT
        || (continuation && c.offset == 0)
        || !valid_short_rank_selector(&c.content)
        || (!c.board.is_empty() && !valid_short_rank_selector(&c.board))
        || c.seen.len() > SHORT_RANK_SEEN_LIMIT
        || c.session.len() > SHORT_RANK_SESSION_LIMIT
        || has_control_chars(&c.session)
        || (continuation && (c.seen.is_empty() || c.session.is_empty()))
    {
        return Err(invalid("catalog.short_rank.cursor"));
    }
    let mut seen = HashSet::with_capacity(c.seen.len());
    for id in &c.seen {
        if !short_rank_digits(id) || !seen.insert(id) {
            return Err(invalid("catalog.short_rank.cursor_seen"));
        }
    }
    Ok(())
}
fn validate_short_rank_url(v: &str) -> Result<(), CoreError> {
    if v.is_empty() {
        return Ok(());
    }
    let p = parse_absolute_url(v).ok_or_else(|| protocol("catalog.short_rank.url"))?;
    if p.authority.is_empty() || (p.scheme != "https" && p.scheme != "http") {
        return Err(protocol("catalog.short_rank.url"));
    }
    Ok(())
}
fn validate_short_rank_response(r: &mut CatalogShortRankResponse) -> Result<(), CoreError> {
    if r.contents.len() > SHORT_RANK_SELECTOR_LIMIT
        || r.items.len() > SHORT_RANK_ITEM_LIMIT
        || r.next_offset > SHORT_RANK_OFFSET_LIMIT
        || r.session_id.len() > SHORT_RANK_SESSION_LIMIT
        || has_control_chars(&r.session_id)
        || r.version.len() > SHORT_RANK_TEXT_LIMIT
        || has_control_chars(&r.version)
    {
        return Err(protocol("catalog.short_rank.bounds"));
    }
    let mut total_boards = 0usize;
    for c in &r.contents {
        if !valid_short_rank_selector(&c.id)
            || c.name.len() > SHORT_RANK_TEXT_LIMIT
            || has_control_chars(&c.name)
            || c.boards.len() > SHORT_RANK_SELECTOR_LIMIT
        {
            return Err(protocol("catalog.short_rank.content"));
        }
        total_boards = total_boards.saturating_add(c.boards.len());
        if total_boards > SHORT_RANK_TOTAL_BOARD_LIMIT {
            return Err(protocol("catalog.short_rank.aggregate_board_limit"));
        }
        for b in &c.boards {
            if !valid_short_rank_selector(&b.id)
                || b.name.len() > SHORT_RANK_TEXT_LIMIT
                || has_control_chars(&b.name)
            {
                return Err(protocol("catalog.short_rank.board"));
            }
        }
    }
    for (i, item) in r.items.iter().enumerate() {
        if item.position != i + 1
            || item.score.len() > SHORT_RANK_TEXT_LIMIT
            || has_control_chars(&item.score)
            || item.title.len() > SHORT_RANK_TEXT_LIMIT
            || has_control_chars(&item.title)
            || item.actor.len() > SHORT_RANK_TEXT_LIMIT
            || has_control_chars(&item.actor)
            || item.intro.len() > SHORT_RANK_TEXT_LIMIT
            || has_control_chars(&item.intro)
            || item.details.len() > SHORT_RANK_ITEM_LIMIT
        {
            return Err(protocol("catalog.short_rank.item"));
        }
        if !item.series_id.is_empty() {
            if !short_rank_digits(&item.series_id) || item.title.trim().is_empty() {
                return Err(protocol("catalog.short_rank.work_item"));
            }
            validate_short_rank_url(&item.cover_url)?;
        } else {
            if !short_rank_digits(&item.actor_id)
                || (!item.user_id.is_empty() && !short_rank_digits(&item.user_id))
                || item.actor.trim().is_empty()
            {
                return Err(protocol("catalog.short_rank.actor_item"));
            }
            validate_short_rank_url(&item.avatar_url)?;
        }
        for d in &item.details {
            if d.len() > SHORT_RANK_TEXT_LIMIT || has_control_chars(d) {
                return Err(protocol("catalog.short_rank.detail"));
            }
        }
        if let Some(change) = &item.change {
            if !(0..=3).contains(&change.kind) || !(0..=10_000).contains(&change.places) {
                return Err(protocol("catalog.short_rank.change_bounds"));
            }
        }
    }
    Ok(())
}

fn collect_rank_groups(
    node: &Value,
    depth: usize,
    seen: &mut HashSet<String>,
    groups: &mut Vec<CatalogRankGroup>,
) -> Result<(), CoreError> {
    if depth > RANK_TREE_DEPTH_LIMIT {
        return Err(protocol("catalog.rank_groups.depth"));
    }
    if groups.len() >= RANK_GROUP_LIMIT {
        return Ok(());
    }
    match node {
        Value::Object(object) => {
            if let Some(Value::Object(category)) = object.get("rank_with_category_data") {
                if let Some(Value::Array(rows)) = category.get("rank_algo_list") {
                    for row in rows {
                        let Some(row) = row.as_object() else {
                            continue;
                        };
                        let id = rank_any_string(row.get("rank_algo"));
                        let name = rank_any_string(row.get("rank_name")).trim().to_owned();
                        if id.is_empty()
                            || name.is_empty()
                            || id.len() > 32
                            || has_control_chars(&id)
                            || name.len() > 64
                            || has_control_chars(&name)
                            || !seen.insert(id.clone())
                        {
                            continue;
                        }
                        groups.push(CatalogRankGroup { id, name });
                        if groups.len() >= RANK_GROUP_LIMIT {
                            return Ok(());
                        }
                    }
                }
            }
            for child in object.values() {
                collect_rank_groups(child, depth + 1, seen, groups)?;
            }
        }
        Value::Array(rows) => {
            for child in rows {
                collect_rank_groups(child, depth + 1, seen, groups)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[derive(Deserialize)]
struct RankGroupsCodeEnvelope {
    #[serde(default)]
    code: Option<Value>,
}

struct RankTreeBudget {
    nodes: usize,
}

struct RankTreeSeed<'a> {
    depth: usize,
    budget: &'a mut RankTreeBudget,
}

impl<'de> DeserializeSeed<'de> for RankTreeSeed<'_> {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        if self.depth > RANK_TREE_DEPTH_LIMIT {
            return Err(<D::Error as serde::de::Error>::custom(
                "rank-groups response nesting exceeds its limit",
            ));
        }
        self.budget.nodes += 1;
        if self.budget.nodes > RANK_TREE_NODE_LIMIT {
            return Err(<D::Error as serde::de::Error>::custom(
                "rank-groups response exceeds its node limit",
            ));
        }
        deserializer.deserialize_any(RankTreeVisitor {
            depth: self.depth,
            budget: self.budget,
        })
    }
}

struct RankTreeVisitor<'a> {
    depth: usize,
    budget: &'a mut RankTreeBudget,
}

impl<'de> Visitor<'de> for RankTreeVisitor<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value within the rank-groups tree limits")
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(())
    }

    fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(())
    }

    fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(())
    }

    fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(())
    }

    fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(())
    }

    fn visit_str<E>(self, _value: &str) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(())
    }

    fn visit_string<E>(self, _value: String) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(())
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let depth = self.depth + 1;
        let budget = self.budget;
        while sequence
            .next_element_seed(RankTreeSeed {
                depth,
                budget: &mut *budget,
            })?
            .is_some()
        {}
        Ok(())
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let depth = self.depth + 1;
        let budget = self.budget;
        while map.next_key::<IgnoredAny>()?.is_some() {
            map.next_value_seed(RankTreeSeed {
                depth,
                budget: &mut *budget,
            })?;
        }
        Ok(())
    }
}

fn preflight_rank_groups_tree(body: &[u8]) -> Result<(), CoreError> {
    let mut deserializer = serde_json::Deserializer::from_slice(body);
    let mut budget = RankTreeBudget { nodes: 0 };
    RankTreeSeed {
        depth: 0,
        budget: &mut budget,
    }
    .deserialize(&mut deserializer)
    .map_err(|_| protocol("catalog.rank_groups.tree"))?;
    deserializer
        .end()
        .map_err(|_| protocol("catalog.rank_groups.trailing_data"))?;
    Ok(())
}

fn rank_any_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

fn parse_rank_integer(value: Option<&Value>, op: &str) -> Result<i64, CoreError> {
    let raw = wire_string(value)?;
    if raw.is_empty() {
        return Ok(0);
    }
    raw.parse::<i64>().map_err(|_| protocol(op))
}

fn rank_from_recommendation(value: Option<&Value>) -> i64 {
    let Some(value) = value else {
        return 0;
    };
    let parsed;
    let object = if let Some(encoded) = value.as_str() {
        parsed = serde_json::from_str::<Value>(encoded).ok();
        parsed.as_ref().and_then(Value::as_object)
    } else {
        value.as_object()
    };
    let Some(object) = object else {
        return 0;
    };
    let rank = parse_rank_integer(object.get("rank"), "catalog.rank_rows.rank").unwrap_or(0);
    if (1..=100_000).contains(&rank) {
        rank
    } else {
        0
    }
}

#[cfg(test)]
mod discover_tests {
    use super::{
        CatalogDiscoverChange, CatalogDiscoverContinuation, CatalogDiscoverOptions,
        DISCOVER_AGGREGATE_LIMIT, DISCOVER_ITEM_LIMIT, V103CatalogProtocol,
    };
    use core_model::{CatalogItem, DeviceProfile};

    fn profile() -> Result<DeviceProfile, Box<dyn std::error::Error>> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/m3/registered_device_profile.json"
        );
        Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
    }

    fn continuation() -> CatalogDiscoverContinuation {
        CatalogDiscoverContinuation {
            cell_id: "7100000000000811".to_owned(),
            session_id: "discovery-session-a".to_owned(),
            client_template: "2".to_owned(),
            show_type: "169".to_owned(),
            tab_type: "16".to_owned(),
            offset: 0,
        }
    }

    #[test]
    fn discover_channel_and_signed_request_contracts_match_go()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let profile = profile()?;
        let cases = [
            ("", "-1", 16, "7"),
            ("推荐", "-1", 16, "7"),
            ("recommend", "-1", 16, "7"),
            ("漫剧", "36", 36, "7"),
            ("motion", "36", 36, "7"),
            ("真人剧", "39", 39, "7"),
            ("live", "39", 39, "7"),
            ("找剧", "8", 8, "0"),
            ("首页真人剧", "38", 38, "0"),
            ("首页漫剧", "32", 32, "0"),
            ("电影", "14", 14, "0"),
            ("听书", "5", 5, "0"),
            ("小说", "2", 2, "0"),
            ("社区", "33", 33, "10"),
            ("漫画", "9", 9, "0"),
            ("大视听", "19", 19, "0"),
            ("经典", "11", 11, "0"),
            ("知识", "12", 12, "0"),
        ];
        for (name, tab, response_tab, bottom) in cases {
            let channel = protocol.resolve_discover_channel(name)?;
            assert_eq!(channel.request_tab, tab, "{name}");
            assert_eq!(channel.response_tab, response_tab, "{name}");
            assert_eq!(channel.bottom_tab, bottom, "{name}");
            let request =
                protocol.build_discover_tab_request(&profile, &channel, 1_796_379_072_345, 301)?;
            assert!(request.signed);
            assert!(request.url.contains("/reading/bookapi/bookmall/tab/v1/?"));
            let order = [
                &format!("tab_type={tab}"),
                "offset=0",
                "client_req_type=3",
                &format!("bottom_tab_type={bottom}"),
                "bottom_tab_type_list=7%2C0%2C1%2C2%2C3%2C4",
            ];
            let positions = order
                .iter()
                .map(|part| request.url.find(*part))
                .collect::<Vec<_>>();
            assert!(
                positions.iter().all(Option::is_some),
                "{name} {}",
                request.url
            );
            assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{name}");
            assert!(
                request
                    .url
                    .ends_with("ts=1796379072&_rticket=1796379072345")
            );
        }
        assert!(protocol.resolve_discover_channel("unknown").is_err());
        let mut forged = protocol.resolve_discover_channel("推荐")?;
        forged.request_tab = "36".to_owned();
        assert!(
            protocol
                .build_discover_tab_request(&profile, &forged, 1_796_379_072_345, 302)
                .is_err()
        );

        let cell_request = protocol.build_discover_cell_change_request(
            &profile,
            &continuation(),
            1_796_379_072_345,
            303,
        )?;
        assert!(cell_request.signed);
        assert!(
            cell_request
                .url
                .contains("/reading/bookapi/bookmall/cell/change/v1/?")
        );
        let cell_order = [
            "cell_id=7100000000000811",
            "offset=0",
            "limit=20",
            "change_type=0",
            "tab_type=16",
            "show_type=169",
            "client_req_type=2",
            "session_id=discovery-session-a",
            "client_template=2",
        ];
        let positions = cell_order
            .iter()
            .map(|part| cell_request.url.find(part))
            .collect::<Vec<_>>();
        assert!(positions.iter().all(Option::is_some));
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        let mut invalid = continuation();
        invalid.cell_id = "bad".to_owned();
        assert!(
            protocol
                .build_discover_cell_change_request(&profile, &invalid, 1_796_379_072_345, 304)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn discover_tab_and_cell_change_golden_fixtures_match_wire_shapes()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let channel = protocol.resolve_discover_channel("推荐")?;
        let tab = protocol.parse_discover_tab_response(
            200,
            include_bytes!("../../../fixtures/m3/discover_tab_response.json"),
            &channel,
        )?;
        let expected_tab: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m3/discover_tab_expected.json"
        ))?;
        assert_eq!(serde_json::to_value(&tab)?, expected_tab);
        assert_eq!(tab.items.len(), 1);
        assert_eq!(tab.items[0].id, "7100000000000812");
        assert_eq!(tab.items[0].title, "Amber Harbor");
        assert_eq!(tab.items[0].episode_count, 12);
        let next = tab
            .continuation
            .as_ref()
            .ok_or("tab continuation missing")?;
        assert_eq!(next.cell_id, "7100000000000811");
        assert_eq!(next.session_id, "discovery-session-a");
        assert_eq!(next.client_template, "2");
        assert_eq!(next.tab_type, "16");
        assert_eq!(next.show_type, "169");

        let change = protocol.parse_discover_cell_change_response(
            200,
            include_bytes!("../../../fixtures/m3/discover_change_response.json"),
        )?;
        let expected_change: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m3/discover_change_expected.json"
        ))?;
        assert_eq!(serde_json::to_value(&change)?, expected_change);
        assert_eq!(change.items.len(), 2);
        assert_eq!(change.items[1].id, "7100000000000813");
        assert_eq!(change.items[1].episode_count, 3);
        assert_eq!(change.next_offset, 24);
        assert_eq!(change.session_id, "discovery-session-b");

        let last = protocol.parse_discover_cell_change_response(
            200,
            include_bytes!("../../../fixtures/m3/discover_last_response.json"),
        )?;
        let expected_last: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m3/discover_last_expected.json"
        ))?;
        assert_eq!(serde_json::to_value(last)?, expected_last);
        Ok(())
    }

    #[test]
    fn discover_cursor_is_canonical_channel_bound_and_paginates_deduplicated_rows()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let channel = protocol.resolve_discover_channel("推荐")?;
        let next = continuation();
        let token = V103CatalogProtocol::encode_discover_cursor(
            &channel.name,
            &CatalogDiscoverContinuation {
                offset: 24,
                ..next.clone()
            },
        )?;
        assert!(token.starts_with("d1."));
        let decoded = V103CatalogProtocol::decode_discover_cursor(&token)?
            .ok_or("discovery cursor did not decode")?;
        assert_eq!(decoded.0, "推荐");
        assert_eq!(decoded.1.offset, 24);
        assert_eq!(decoded.1.cell_id, next.cell_id);

        let resolved = protocol.resolve_discover_options(&CatalogDiscoverOptions {
            cursor: token.clone(),
            ..CatalogDiscoverOptions::default()
        })?;
        assert_eq!(resolved.channel, channel);
        assert_eq!(
            resolved.continuation.as_ref().map(|value| value.offset),
            Some(24)
        );
        assert!(
            protocol
                .resolve_discover_options(&CatalogDiscoverOptions {
                    channel: "漫剧".to_owned(),
                    cursor: token.clone(),
                })
                .is_err()
        );
        for invalid in ["bad", "d1.!", "d1.A", "d1.eyJDaGFubmVsIjoi5o6o5o6oIn0"] {
            assert!(V103CatalogProtocol::decode_discover_cursor(invalid).is_err());
        }

        let preloaded = vec![
            CatalogItem {
                id: "7100000000000812".to_owned(),
                title: "Amber Harbor".to_owned(),
                ..CatalogItem::default()
            },
            CatalogItem {
                id: "7100000000000814".to_owned(),
                title: "Quiet Station".to_owned(),
                ..CatalogItem::default()
            },
        ];
        let change = CatalogDiscoverChange {
            items: vec![
                CatalogItem {
                    id: "7100000000000812".to_owned(),
                    title: "Duplicate".to_owned(),
                    ..CatalogItem::default()
                },
                CatalogItem {
                    id: "7100000000000813".to_owned(),
                    title: "River Archive".to_owned(),
                    ..CatalogItem::default()
                },
            ],
            has_more: true,
            next_offset: 24,
            session_id: "discovery-session-b".to_owned(),
        };
        let page =
            V103CatalogProtocol::finish_discover_page(&preloaded, &next, &change, &channel.name)?;
        assert_eq!(page.items.as_ref().map(Vec::len), Some(3));
        assert_eq!(
            page.items.as_ref().map(|items| items[0].title.as_str()),
            Some("Amber Harbor")
        );
        assert!(page.has_more);
        let page_cursor = V103CatalogProtocol::decode_discover_cursor(&page.cursor)?
            .ok_or("page cursor missing")?;
        assert_eq!(page_cursor.1.offset, 24);
        assert_eq!(page_cursor.1.session_id, "discovery-session-b");
        assert!(
            V103CatalogProtocol::finish_discover_page(
                &preloaded,
                &next,
                &CatalogDiscoverChange {
                    has_more: true,
                    next_offset: 0,
                    items: vec![preloaded[0].clone()],
                    ..CatalogDiscoverChange::default()
                },
                &channel.name,
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn discover_card_skips_a_thousand_episode_video_list() -> Result<(), Box<dyn std::error::Error>>
    {
        let protocol = V103CatalogProtocol::default();
        let channel = protocol.resolve_discover_channel("推荐")?;
        let episodes = (0..1_000)
            .map(|index| {
                serde_json::json!({
                    "video_id": format!("episode-{index}"),
                    "cover": format!("https://media.example.invalid/episode-{index}.jpg")
                })
            })
            .collect::<Vec<_>>();
        let body = serde_json::json!({
            "code": 0,
            "data": {
                "tab_item": [{
                    "tab_type": 16,
                    "has_more": false,
                    "cell_data": [{
                        "video_data": [{
                            "series_id_str": "7703596559572667454",
                            "video_detail": {
                                "series_title": "灵葫仙缘：凡夫问道",
                                "series_intro": "bounded discover fixture",
                                "series_cover": "",
                                "episode_cnt": 1_000,
                                "video_list": episodes
                            }
                        }]
                    }]
                }]
            }
        });

        let parsed =
            protocol.parse_discover_tab_response(200, &serde_json::to_vec(&body)?, &channel)?;
        assert_eq!(parsed.items.len(), 1);
        assert_eq!(parsed.items[0].id, "7703596559572667454");
        assert_eq!(parsed.items[0].episode_count, 1_000);
        assert_eq!(
            parsed.items[0].cover_url,
            "https://media.example.invalid/episode-0.jpg"
        );
        Ok(())
    }

    #[test]
    fn discover_parsers_reject_bad_envelopes_offsets_and_unbounded_fanout()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let channel = protocol.resolve_discover_channel("推荐")?;
        for (status, body) in [
            (503, "{}"),
            (200, "not-json"),
            (200, r#"{"code":13,"data":{"tab_item":[]}}"#),
            (200, r#"{"code":0,"data":{"tab_item":"bad"}}"#),
            (
                200,
                r#"{"code":0,"data":{"tab_item":[{"tab_type":16,"has_more":"yes"}]}}"#,
            ),
        ] {
            assert!(
                protocol
                    .parse_discover_tab_response(status, body.as_bytes(), &channel)
                    .is_err()
            );
        }
        for (status, body) in [
            (502, "{}"),
            (200, "not-json"),
            (200, r#"{"code":9,"data":{}}"#),
            (200, r#"{"code":0,"data":{"next_offset":-1}}"#),
            (200, r#"{"code":0,"data":{"session_id":"bad\nsession"}}"#),
            (
                200,
                r#"{"code":0,"data":{"cell_view":{"cell_data":"bad"}}}"#,
            ),
        ] {
            assert!(
                protocol
                    .parse_discover_cell_change_response(status, body.as_bytes())
                    .is_err()
            );
        }
        let excessive = serde_json::json!({
            "code": 0,
            "data": { "cell_view": { "cell_data": (0..DISCOVER_AGGREGATE_LIMIT + 1)
                .map(|_| serde_json::json!({}))
                .collect::<Vec<_>>() } }
        });
        assert!(
            protocol
                .parse_discover_cell_change_response(200, &serde_json::to_vec(&excessive)?)
                .is_err()
        );
        let too_many_books = serde_json::json!({
            "code": 0,
            "data": { "cell_view": { "cell_data": [{
                "book_data": (0..DISCOVER_ITEM_LIMIT + 1)
                    .map(|index| serde_json::json!({
                        "book_id": format!("7100000000001{index:03}"),
                        "book_name": "Book"
                    })).collect::<Vec<_>>()
            }] } }
        });
        assert!(
            protocol
                .parse_discover_cell_change_response(200, &serde_json::to_vec(&too_many_books)?)
                .is_err()
        );
        Ok(())
    }
}

#[cfg(test)]
mod short_rank_limit_tests {
    use super::V103CatalogProtocol;
    use serde_json::{Value, json};

    #[test]
    fn accepts_thirty_one_rank_boards_across_six_realistic_categories()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut body: Value = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m3/short_rank_work_response.json"
        ))?;
        let board_counts = [9usize, 2, 5, 7, 7, 1];
        let groups = board_counts
            .iter()
            .enumerate()
            .map(|(group, count)| {
                json!({
                    "selector_item_id": format!("content_{group}"),
                    "show_name": format!("Category {group}"),
                    "is_selected": group == 0,
                    "sub_cell_selector": {
                        "outer_row": {
                            "items": (0..*count).map(|board| json!({
                                "selector_item_id": format!("board_{group}_{board}"),
                                "show_name": format!("Board {group}/{board}"),
                                "is_selected": board == 0
                            })).collect::<Vec<_>>()
                        }
                    }
                })
            })
            .collect::<Vec<_>>();
        body["data"]["cell_view"]["cell_selector"]["outer_row"]["items"] = json!(groups);
        let response = V103CatalogProtocol::default()
            .parse_short_rank_response(200, &serde_json::to_vec(&body)?)?;
        assert_eq!(response.contents.len(), 6);
        assert_eq!(
            response
                .contents
                .iter()
                .map(|group| group.boards.len())
                .sum::<usize>(),
            31
        );
        Ok(())
    }
}

#[cfg(test)]
mod rank_tests {
    use super::{
        CatalogRankRowsOptions, RANK_DEFAULT_CELL_ID, RANK_GROUP_LIMIT, RANK_ITEM_LIMIT,
        RANK_OFFSET_LIMIT, RANK_TREE_DEPTH_LIMIT, RANK_TREE_NODE_LIMIT, V103CatalogProtocol,
    };
    use core_model::DeviceProfile;
    use serde_json::json;

    fn profile() -> Result<DeviceProfile, Box<dyn std::error::Error>> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/m3/registered_device_profile.json"
        );
        Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
    }

    #[test]
    fn classic_rank_requests_match_legacy_routes_order_and_defaults()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let profile = profile()?;
        let groups = protocol.build_rank_groups_request(&profile, 1_796_379_072_345, 401)?;
        assert!(groups.signed);
        assert!(groups.url.contains("/reading/bookapi/bookmall/tab/v1/?"));
        let expected_groups = [
            "tab_type=11",
            "offset=0",
            "client_req_type=3",
            "bottom_tab_type=0",
            "bottom_tab_type_list=7%2C0%2C1%2C2%2C3%2C4",
        ];
        let positions = expected_groups
            .iter()
            .map(|part| groups.url.find(part))
            .collect::<Vec<_>>();
        assert!(positions.iter().all(Option::is_some));
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));

        let default_rows = protocol.build_rank_rows_request(
            &profile,
            &CatalogRankRowsOptions {
                cell_id: String::new(),
                offset: 40,
            },
            1_796_379_072_345,
            402,
        )?;
        assert!(default_rows.signed);
        assert!(
            default_rows
                .url
                .contains("/reading/bookapi/bookmall/cell/change/v1/?")
        );
        let row_order = [
            &format!("cell_id={RANK_DEFAULT_CELL_ID}"),
            "show_type=169",
            "offset=40",
            "limit=20",
            "change_type=1",
            "tab_type=11",
            "client_req_type=3",
            "user_is_login=0",
        ];
        let positions = row_order
            .iter()
            .map(|part| default_rows.url.find(*part))
            .collect::<Vec<_>>();
        assert!(positions.iter().all(Option::is_some));
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));

        let whitespace_default = protocol.build_rank_rows_request(
            &profile,
            &CatalogRankRowsOptions {
                cell_id: "   ".to_owned(),
                offset: 0,
            },
            1_796_379_072_345,
            403,
        )?;
        assert!(
            whitespace_default
                .url
                .contains(&format!("cell_id={RANK_DEFAULT_CELL_ID}"))
        );
        for invalid in ["bad", " 123456", "123456 ", "1\\n2"] {
            assert!(
                protocol
                    .build_rank_rows_request(
                        &profile,
                        &CatalogRankRowsOptions {
                            cell_id: invalid.to_owned(),
                            offset: 0,
                        },
                        1_796_379_072_345,
                        404,
                    )
                    .is_err(),
                "accepted invalid cell ID {invalid:?}"
            );
        }
        for offset in [-1, RANK_OFFSET_LIMIT + 1] {
            assert!(
                protocol
                    .build_rank_rows_request(
                        &profile,
                        &CatalogRankRowsOptions {
                            cell_id: String::new(),
                            offset,
                        },
                        1_796_379_072_345,
                        405,
                    )
                    .is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn rank_golden_parsers_preserve_group_order_scores_and_last_page_json()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let groups = protocol.parse_rank_groups_response(
            200,
            include_bytes!("../../../fixtures/m3/rank_groups_response.json"),
        )?;
        let expected_groups: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m3/rank_groups_expected.json"
        ))?;
        assert_eq!(serde_json::to_value(&groups)?, expected_groups);
        assert_eq!(groups.len(), 2);

        let page = protocol.parse_rank_rows_response(
            200,
            include_bytes!("../../../fixtures/m3/rank_rows_response.json"),
            0,
        )?;
        let expected_page: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m3/rank_rows_expected.json"
        ))?;
        assert_eq!(serde_json::to_value(&page)?, expected_page);
        assert_eq!(page.items[0].rank, 1);
        assert_eq!(page.items[1].rank, 2);
        assert_eq!(page.next_offset, 20);

        let last = protocol.parse_rank_rows_response(
            200,
            include_bytes!("../../../fixtures/m3/rank_rows_last_response.json"),
            20,
        )?;
        let expected_last: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m3/rank_rows_last_expected.json"
        ))?;
        assert_eq!(serde_json::to_value(&last)?, expected_last);
        assert_eq!(last.next_offset, 0);
        let serialized_last = serde_json::to_value(&last)?;
        let last_object = serialized_last
            .as_object()
            .ok_or("serialized rank page should be a JSON object")?;
        assert!(!last_object.contains_key("next_offset"));

        let empty = protocol.parse_rank_rows_response(
            200,
            include_bytes!("../../../fixtures/m3/rank_rows_empty_response.json"),
            0,
        )?;
        let expected_empty: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m3/rank_rows_empty_expected.json"
        ))?;
        assert_eq!(serde_json::to_value(&empty)?, expected_empty);
        assert!(empty.items.is_empty());
        Ok(())
    }

    #[test]
    fn rank_rows_derive_missing_and_null_next_offset_from_raw_rows()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        for next_offset in ["", r#", "next_offset": null"#] {
            let body = if next_offset.is_empty() {
                r#"{"code":0,"data":{"has_more":true,"cell_view":{"book_data":[
                    {"book_id":"7100000000000911","book_name":"Valid"},
                    {"book_id":"","book_name":"Filtered"}
                ]}}}"#
                    .to_owned()
            } else {
                r#"{"code":0,"data":{"has_more":true,"next_offset":null,"cell_view":{"book_data":[
                    {"book_id":"7100000000000912","book_name":"Null offset"}
                ]}}}"#
                    .to_owned()
            };
            let start = if next_offset.is_empty() { 20 } else { 40 };
            let page = protocol.parse_rank_rows_response(200, body.as_bytes(), start)?;
            let expected = if next_offset.is_empty() { 22 } else { 41 };
            assert_eq!(page.next_offset, expected);
        }
        let boundary = r#"{"code":0,"data":{"has_more":true,"cell_view":{"book_data":[
            {"book_id":"7100000000000913","book_name":"Boundary"}
        ]}}}"#;
        assert!(
            protocol
                .parse_rank_rows_response(200, boundary.as_bytes(), RANK_OFFSET_LIMIT)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn rank_parsers_reject_invalid_envelopes_offsets_and_unbounded_collections()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        for (status, body) in [
            (503, "{}"),
            (200, "not-json"),
            (200, r#"{"code":13,"data":{}}"#),
            (200, r#"{"code":0,"data":{"has_more":"yes"}}"#),
            (200, r#"{"code":0,"data":{"cell_view":[]}}"#),
            (
                200,
                r#"{"code":0,"data":{"has_more":true,"next_offset":0,"cell_view":{"book_data":[{"book_id":"7100000000000914","book_name":"No advance"}]}}}"#,
            ),
            (
                200,
                r#"{"code":0,"data":{"cell_view":{"book_data":[{"book_id":"7100000000000915","book_name":"Bad score","rank_score":{"x":1}}]}}}"#,
            ),
            (
                200,
                r#"{"code":0,"data":{"cell_view":{"book_data":[{"book_id":"7100000000000916","book_name":"Bad control","rank_score":"bad\u0000score"}]}}}"#,
            ),
        ] {
            assert!(
                protocol
                    .parse_rank_rows_response(status, body.as_bytes(), 0)
                    .is_err(),
                "accepted rank payload {body}"
            );
        }
        assert!(
            protocol
                .parse_rank_groups_response(200, br#"{"code":10001}"#)
                .is_err()
        );
        assert!(protocol.parse_rank_rows_response(502, b"{}", 0).is_err());
        assert!(protocol.parse_rank_rows_response(200, b"{}", -1).is_err());
        let too_many = json!({
            "code": 0,
            "data": {
                "cell_view": {
                    "book_data": (0..=RANK_ITEM_LIMIT).map(|index| json!({
                        "book_id": format!("7100000000001{index:03}"),
                        "book_name": "Book"
                    })).collect::<Vec<_>>()
                }
            }
        });
        assert!(
            protocol
                .parse_rank_rows_response(200, &serde_json::to_vec(&too_many)?, 0)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn rank_groups_walk_accepts_realistic_trees_and_remains_hard_bounded() {
        let protocol = V103CatalogProtocol::default();

        let mut deep = json!(0);
        for _ in 0..=RANK_TREE_DEPTH_LIMIT {
            deep = json!({"nested": deep});
        }
        let too_deep = json!({"code": 0, "data": deep});
        assert!(
            protocol
                .parse_rank_groups_response(200, &serde_json::to_vec(&too_deep).unwrap_or_default())
                .is_err()
        );

        // A common metadata tail can easily exceed the old 512-node limit.
        // It must not hide otherwise valid ranking groups.
        let realistic_large_tree = json!({
            "code": 0,
            "data": {
                "rank_with_category_data": {
                    "rank_algo_list": [
                        {"rank_algo": "daily_hot", "rank_name": "日榜"},
                        {"rank_algo": "weekly_hot", "rank_name": "周榜"}
                    ]
                },
                "metadata_padding": (0..600).map(|index| json!({
                    "slot": index,
                    "metadata": null
                })).collect::<Vec<_>>()
            }
        });
        let realistic_groups = protocol
            .parse_rank_groups_response(
                200,
                &serde_json::to_vec(&realistic_large_tree).unwrap_or_default(),
            )
            .unwrap_or_default();
        assert_eq!(realistic_groups.len(), 2);
        assert_eq!(realistic_groups[0].id, "daily_hot");
        assert_eq!(realistic_groups[1].id, "weekly_hot");

        let over_nodes = json!({
            "code": 0,
            "data": (0..=RANK_TREE_NODE_LIMIT).map(|_| json!(null)).collect::<Vec<_>>()
        });
        assert!(
            protocol
                .parse_rank_groups_response(
                    200,
                    &serde_json::to_vec(&over_nodes).unwrap_or_default()
                )
                .is_err()
        );

        let many = json!({
            "code": 0,
            "data": {
                "rank_with_category_data": {
                    "rank_algo_list": (0..=RANK_GROUP_LIMIT)
                        .map(|index| json!({
                            "rank_algo": format!("algorithm_{index}"),
                            "rank_name": format!("Group {index}")
                        })).collect::<Vec<_>>()
                }
            }
        });
        let groups = protocol
            .parse_rank_groups_response(200, &serde_json::to_vec(&many).unwrap_or_default())
            .unwrap_or_default();
        assert_eq!(groups.len(), RANK_GROUP_LIMIT);

        // The complete tree is still preflighted after the result cap, but the
        // higher explicit budget allows a realistic unused metadata tail.
        let many_with_oversized_tail = json!({
            "code": 0,
            "data": {
                "rank_with_category_data": {
                    "rank_algo_list": (0..RANK_GROUP_LIMIT)
                        .map(|index| json!({
                            "rank_algo": format!("early_{index}"),
                            "rank_name": format!("Early {index}")
                        }))
                        .collect::<Vec<_>>()
                },
                "padding": (0..600).map(|_| json!(null)).collect::<Vec<_>>()
            }
        });
        let groups_with_tail = protocol
            .parse_rank_groups_response(
                200,
                &serde_json::to_vec(&many_with_oversized_tail).unwrap_or_default(),
            )
            .unwrap_or_default();
        assert_eq!(groups_with_tail.len(), RANK_GROUP_LIMIT);

        let raw_group_id = br#"{"code":0,"data":{"rank_with_category_data":{"rank_algo_list":[{"rank_algo":" raw-id ","rank_name":"  Raw Name  "}]}}}"#;
        let raw_groups = protocol
            .parse_rank_groups_response(200, raw_group_id)
            .unwrap_or_default();
        assert_eq!(
            raw_groups.first().map(|group| group.id.as_str()),
            Some(" raw-id ")
        );
        assert_eq!(
            raw_groups.first().map(|group| group.name.as_str()),
            Some("Raw Name")
        );
    }
}

// M3 public-profile and short-filter contracts. These adapters deliberately
// operate on synthetic/de-identified wire data; they do not perform network I/O.
const PERSON_PROFILE_PATH: &str = "/reading/user/profile/get/v1/";
const PERSON_WORKS_PATH_PREFIX: &str = "/novel/commentapi/user/profile/";
const PERSON_WORKS_PATH_SUFFIX: &str = "/v1";
const PERSON_ID_LIMIT: usize = 25;
const PERSON_TEXT_LIMIT: usize = 512;
const PERSON_TAG_LIMIT: usize = 32;
const PERSON_ITEMS_LIMIT: usize = 18;
const PERSON_SUBTABS_LIMIT: usize = 100;
const PERSON_NEXT_CURSOR_LIMIT: usize = 1024;
const PERSON_CURSOR_LIMIT: usize = 4096;

const SHORT_FILTER_PATH: &str = "/reading/distribution/category/landpage/v1/";
const SHORT_FILTER_CURSOR_LIMIT: usize = 4096;
const SHORT_FILTER_OFFSET_LIMIT: usize = 100_000;
const SHORT_FILTER_SEEN_LIMIT: usize = 64;
const SHORT_FILTER_ITEM_LIMIT: usize = 18;
const SHORT_FILTER_ROW_LIMIT: usize = 20;
const SHORT_FILTER_OPTION_LIMIT: usize = 100;
const SHORT_FILTER_SELECTION_LIMIT: usize = 8;
const SHORT_FILTER_VALUE_LIMIT: usize = 128;
const SHORT_FILTER_SESSION_LIMIT: usize = 256;
const SHORT_FILTER_KEYS: [&str; 8] = [
    "category_dim_epoch",
    "online_time",
    "gender",
    "category_dim_role",
    "genre",
    "creation_status",
    "sort",
    "category_dim_theme",
];

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogPerson {
    pub user_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub avatar_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub followers: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub likes: i64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogPersonWork {
    pub series_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover_url: String,
    // Go's time.Time is serialized even when it is the zero value.
    #[serde(default)]
    pub cover_expires_at: GoTime,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub episode_count: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub heat: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub plays: i64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogPersonWorksTab {
    pub tab: i64,
    pub sub: i64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogPersonWorksResult {
    pub items: Vec<CatalogPersonWork>,
    pub has_more: bool,
    #[serde(skip)]
    pub next_cursor: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogPersonWorksPage {
    pub items: Vec<CatalogPersonWork>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cursor: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogPersonWorksCursor {
    pub version: u8,
    pub user_id: String,
    pub next_cursor: String,
    pub tab: CatalogPersonWorksTab,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct PersonWorksCursorWire {
    #[serde(rename = "v")]
    version: u8,
    #[serde(rename = "u")]
    user_id: String,
    #[serde(rename = "n")]
    next_cursor: String,
    #[serde(rename = "t")]
    tab: CatalogPersonWorksTab,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogShortFilterOption {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogShortFilterRow {
    pub key: String,
    pub name: String,
    pub options: Vec<CatalogShortFilterOption>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogShortFilterOptions {
    #[serde(rename = "Selections", default)]
    pub selections: BTreeMap<String, Vec<String>>,
    #[serde(rename = "Cursor", default)]
    pub cursor: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogShortFilterResult {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<CatalogShortFilterRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<CatalogItem>,
    #[serde(skip)]
    pub next_offset: usize,
    pub has_more: bool,
    #[serde(skip)]
    pub session_id: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogShortFilterPage {
    pub items: Vec<CatalogItem>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cursor: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogShortFilterCursor {
    #[serde(rename = "v")]
    pub version: u8,
    #[serde(rename = "o")]
    pub offset: usize,
    #[serde(rename = "s", default, skip_serializing_if = "Vec::is_empty")]
    pub seen: Vec<String>,
    #[serde(rename = "x")]
    pub session: String,
    #[serde(rename = "q")]
    pub selections: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogShortFilterResolvedOptions {
    pub selections: BTreeMap<String, Vec<String>>,
    pub offset: usize,
    pub seen: Vec<String>,
    pub session: String,
}

impl V103CatalogProtocol {
    /// Builds the public profile GET using the ordered registered-device query.
    pub fn build_person_profile_request(
        &self,
        profile: &DeviceProfile,
        user_id: &str,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        if !valid_person_id(user_id) || timestamp_ms == 0 {
            return Err(invalid("catalog.person.profile.request"));
        }
        let mut pairs = self.device_query_pairs(profile)?;
        pairs.extend([
            ("user_id".to_owned(), user_id.to_owned()),
            ("user_is_login".to_owned(), "0".to_owned()),
        ]);
        self.build_get(
            PERSON_PROFILE_PATH,
            pairs,
            profile,
            timestamp_ms,
            request_nonce,
        )
    }

    /// Converts a profile response into the player-independent public DTO.
    pub fn parse_person_profile_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<CatalogPerson, CoreError> {
        check_response(status_code, body, "catalog.person.profile.parse")?;
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.person.profile.decode"))?;
        if !root.is_object() {
            return Err(protocol("catalog.person.profile.envelope"));
        }
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.person.profile.service_code"));
        }
        let data = root
            .get("data")
            .and_then(Value::as_object)
            .ok_or_else(|| protocol("catalog.person.profile.data"))?;
        let user = data
            .get("ugc_user")
            .and_then(Value::as_object)
            .ok_or_else(|| protocol("catalog.person.profile.user"))?;
        let base = optional_object(user.get("base_info"), "catalog.person.profile.base_info")?;
        let relation =
            optional_object(user.get("user_relation"), "catalog.person.profile.relation")?;
        let user_tag = optional_object(user.get("user_tag"), "catalog.person.profile.tags")?;
        let user_expand =
            optional_object(user.get("user_expand"), "catalog.person.profile.labels")?;
        let id = wire_string(user.get("user_id"))?;
        let name = strict_optional_text(
            base.and_then(|v| v.get("user_name")),
            "catalog.person.profile.name",
        )?
        .trim()
        .to_owned();
        let description = strict_optional_text(
            base.and_then(|v| v.get("description")),
            "catalog.person.profile.description",
        )?;
        let avatar_url = strict_optional_text(
            base.and_then(|v| v.get("user_avatar")),
            "catalog.person.profile.avatar",
        )?;
        if id.len() > PERSON_ID_LIMIT
            || name.len() > PERSON_TEXT_LIMIT
            || description.len() > 4096
            || avatar_url.len() > 2048
            || has_control_chars(&id)
            || has_control_chars(&name)
            || has_control_chars(&description)
            || has_control_chars(&avatar_url)
        {
            return Err(protocol("catalog.person.profile.fields"));
        }
        let tags = parse_person_text_rows(
            user_tag.and_then(|v| v.get("sub_title_list")),
            "catalog.person.profile.tags",
        )?;
        let labels = parse_person_text_rows(
            user_expand.and_then(|v| v.get("sub_title_list")),
            "catalog.person.profile.labels",
        )?;
        let followers = bounded_wire_int(
            relation.and_then(|v| v.get("fans_num")),
            i64::MAX,
            "catalog.person.profile.followers",
        )?;
        let likes = bounded_wire_int(
            relation.and_then(|v| v.get("recv_digged_count")),
            i64::MAX,
            "catalog.person.profile.likes",
        )?;
        Ok(CatalogPerson {
            user_id: id,
            name,
            description,
            avatar_url,
            tags,
            labels,
            followers,
            likes,
        })
    }

    /// Builds the POST used to discover a person's short-drama tab and sub-tab.
    pub fn build_person_works_tabs_request(
        &self,
        profile: &DeviceProfile,
        user_id: &str,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        if !valid_person_id(user_id) || timestamp_ms == 0 {
            return Err(invalid("catalog.person_works.tabs.request"));
        }
        let body = serde_json::to_vec(&serde_json::json!({
            "aid": 8662,
            "comment_source": 1506,
            "extra_param": {"enter_source": "12"},
            "locate_album_id": "",
            "sort": "time_desc",
            "target_user_id": user_id
        }))
        .map_err(|_| protocol("catalog.person_works.tabs.body"))?;
        let path = format!("{PERSON_WORKS_PATH_PREFIX}{user_id}{PERSON_WORKS_PATH_SUFFIX}");
        self.build_post(
            &path,
            self.device_query_pairs(profile)?,
            profile,
            timestamp_ms,
            request_nonce,
            body,
        )
    }

    /// Returns None when no usable short-drama sub-tab is advertised.
    pub fn parse_person_works_tabs_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<Option<CatalogPersonWorksTab>, CoreError> {
        check_response(status_code, body, "catalog.person_works.tabs.parse")?;
        let root: Value = serde_json::from_slice(body)
            .map_err(|_| protocol("catalog.person_works.tabs.decode"))?;
        if !root.is_object() {
            return Err(protocol("catalog.person_works.tabs.envelope"));
        }
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.person_works.tabs.service_code"));
        }
        let data = root
            .get("data")
            .and_then(Value::as_object)
            .ok_or_else(|| protocol("catalog.person_works.tabs.data"))?;
        let mut parents = bounded_object_array(
            data.get("tabs"),
            PERSON_SUBTABS_LIMIT,
            "catalog.person_works.tabs.rows",
        )?;
        if parents.is_empty() {
            if let Some(value) = data.get("hightlight") {
                if !value.is_null() {
                    let object = value
                        .as_object()
                        .ok_or_else(|| protocol("catalog.person_works.tabs.highlight"))?;
                    parents.push(Value::Object(object.clone()));
                }
            }
        }
        let mut total_subtabs = 0usize;
        let mut decoded_subtabs: Vec<Vec<Value>> = Vec::with_capacity(parents.len());
        for parent in &parents {
            let parent_obj = parent
                .as_object()
                .ok_or_else(|| protocol("catalog.person_works.tabs.parent"))?;
            let children = bounded_object_array(
                parent_obj.get("sub_tabs"),
                PERSON_SUBTABS_LIMIT,
                "catalog.person_works.tabs.sub_tabs",
            )?;
            total_subtabs = total_subtabs.saturating_add(children.len());
            if total_subtabs > PERSON_SUBTABS_LIMIT {
                return Err(protocol("catalog.person_works.tabs.total_sub_tabs"));
            }
            decoded_subtabs.push(children);
        }

        // Prefer a child labelled 剧作 under any parent with a numeric tab id.
        for (index, parent) in parents.iter().enumerate() {
            let object = parent
                .as_object()
                .ok_or_else(|| protocol("catalog.person_works.tabs.parent"))?;
            let Ok(parent_id) = person_tab_number(object.get("tab_type")) else {
                continue;
            };
            for child in &decoded_subtabs[index] {
                let child_obj = child
                    .as_object()
                    .ok_or_else(|| protocol("catalog.person_works.tabs.child"))?;
                let name = strict_optional_text(
                    child_obj.get("name"),
                    "catalog.person_works.tabs.child_name",
                )?;
                if name == "剧作" {
                    if let Ok(sub) = person_tab_number(child_obj.get("tab_type")) {
                        return Ok(Some(CatalogPersonWorksTab {
                            tab: parent_id,
                            sub,
                        }));
                    }
                }
            }
        }
        // Older payloads label the parent tab as 剧作 and expose its children.
        for (index, parent) in parents.iter().enumerate() {
            let object = parent
                .as_object()
                .ok_or_else(|| protocol("catalog.person_works.tabs.parent"))?;
            let name = strict_optional_text(object.get("name"), "catalog.person_works.tabs.name")?;
            if name != "剧作" || decoded_subtabs[index].is_empty() {
                continue;
            }
            let Ok(parent_id) = person_tab_number(object.get("tab_type")) else {
                continue;
            };
            let children = &decoded_subtabs[index];
            let mut selected = &children[0];
            for child in children {
                let child_obj = child
                    .as_object()
                    .ok_or_else(|| protocol("catalog.person_works.tabs.child"))?;
                if strict_optional_text(
                    child_obj.get("name"),
                    "catalog.person_works.tabs.child_name",
                )? == "全部"
                {
                    selected = child;
                    break;
                }
            }
            let selected_obj = selected
                .as_object()
                .ok_or_else(|| protocol("catalog.person_works.tabs.selected"))?;
            if let Ok(sub) = person_tab_number(selected_obj.get("tab_type")) {
                return Ok(Some(CatalogPersonWorksTab {
                    tab: parent_id,
                    sub,
                }));
            }
        }
        Ok(None)
    }

    /// Builds one public-profile works page request. The caller keeps the
    /// opaque continuation cursor and discovered tab together between pages.
    pub fn build_person_works_request(
        &self,
        profile: &DeviceProfile,
        user_id: &str,
        cursor: &str,
        tab: &CatalogPersonWorksTab,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        if !valid_person_id(user_id)
            || cursor.len() > PERSON_NEXT_CURSOR_LIMIT
            || has_control_chars(cursor)
            || !valid_person_works_tab(tab)
            || timestamp_ms == 0
        {
            return Err(invalid("catalog.person_works.request"));
        }
        let body = serde_json::to_vec(&serde_json::json!({
            "comment_source": 1506,
            "count": PERSON_ITEMS_LIMIT,
            "cursor": cursor,
            "extra_param": {"is_video_tab_comment": "1"},
            "locate_post_id": "",
            "profile_user_type": 0,
            "sort": "time_desc",
            "sub_tab_type": tab.sub,
            "tab_type": tab.tab,
            "target_user_id": user_id
        }))
        .map_err(|_| protocol("catalog.person_works.body"))?;
        let path = format!("{PERSON_WORKS_PATH_PREFIX}{user_id}{PERSON_WORKS_PATH_SUFFIX}");
        self.build_post(
            &path,
            self.device_query_pairs(profile)?,
            profile,
            timestamp_ms,
            request_nonce,
            body,
        )
    }

    /// Parses one profile works page; the runtime owns cursor lifecycle.
    pub fn parse_person_works_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<CatalogPersonWorksResult, CoreError> {
        check_response(status_code, body, "catalog.person_works.parse")?;
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.person_works.decode"))?;
        if !root.is_object() {
            return Err(protocol("catalog.person_works.envelope"));
        }
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.person_works.service_code"));
        }
        let data = root
            .get("data")
            .and_then(Value::as_object)
            .ok_or_else(|| protocol("catalog.person_works.data"))?;
        let rows = bounded_object_array(
            data.get("data_list"),
            PERSON_ITEMS_LIMIT,
            "catalog.person_works.rows",
        )?;
        let info = optional_object(data.get("common_list_info"), "catalog.person_works.paging")?;
        let next_cursor = strict_optional_text(
            info.and_then(|v| v.get("cursor")),
            "catalog.person_works.cursor",
        )?;
        let has_more = bool_value(
            info.and_then(|v| v.get("has_more")),
            "catalog.person_works.has_more",
        )?;
        if next_cursor.len() > PERSON_NEXT_CURSOR_LIMIT || has_control_chars(&next_cursor) {
            return Err(protocol("catalog.person_works.cursor"));
        }
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let row_obj = row
                .as_object()
                .ok_or_else(|| protocol("catalog.person_works.row"))?;
            let Some(video_value) = row_obj.get("video").filter(|v| !v.is_null()) else {
                continue;
            };
            let video = video_value
                .as_object()
                .ok_or_else(|| protocol("catalog.person_works.video"))?;
            let id = wire_string(video.get("video_id"))?;
            let common = optional_object(video.get("common"), "catalog.person_works.common")?;
            let stat = optional_object(video.get("stat"), "catalog.person_works.stat")?;
            let expand = optional_object(video.get("expand"), "catalog.person_works.expand")?;
            let title = strict_optional_text(
                common.and_then(|v| v.get("title")),
                "catalog.person_works.title",
            )?
            .trim()
            .to_owned();
            if id.is_empty() || title.is_empty() {
                continue;
            }
            if !valid_catalog_series_id(&id)
                || id == "0"
                || title.len() > PERSON_TEXT_LIMIT
                || has_control_chars(&title)
            {
                return Err(protocol("catalog.person_works.identity"));
            }
            let description = strict_optional_text(
                common.and_then(|v| v.get("intro")),
                "catalog.person_works.description",
            )?;
            let cover_url = strict_optional_text(
                common.and_then(|v| v.get("cover")),
                "catalog.person_works.cover",
            )?;
            if description.len() > 4096
                || cover_url.len() > 2048
                || has_control_chars(&description)
                || has_control_chars(&cover_url)
            {
                return Err(protocol("catalog.person_works.metadata"));
            }
            let episode_count = bounded_wire_int(
                expand.and_then(|v| v.get("episode_cnt")),
                100_000,
                "catalog.person_works.episode_count",
            )?;
            let heat = bounded_wire_int(
                stat.and_then(|v| v.get("hot")),
                i64::MAX,
                "catalog.person_works.heat",
            )?;
            let plays = bounded_wire_int(
                stat.and_then(|v| v.get("play_cnt")),
                i64::MAX,
                "catalog.person_works.plays",
            )?;
            let tags = parse_person_text_rows(
                expand.and_then(|v| v.get("sub_title_list")),
                "catalog.person_works.tags",
            )?;
            items.push(CatalogPersonWork {
                series_id: id,
                title,
                description,
                cover_url: cover_url.clone(),
                cover_expires_at: cover_expiry(&cover_url).unwrap_or_default(),
                episode_count,
                tags,
                heat,
                plays,
            });
        }
        Ok(CatalogPersonWorksResult {
            items,
            has_more,
            next_cursor,
        })
    }

    pub fn encode_person_works_cursor(
        cursor: &CatalogPersonWorksCursor,
    ) -> Result<String, CoreError> {
        valid_person_works_cursor(cursor, false)?;
        let wire = PersonWorksCursorWire {
            version: cursor.version,
            user_id: cursor.user_id.clone(),
            next_cursor: cursor.next_cursor.clone(),
            tab: cursor.tab.clone(),
        };
        let payload = serde_json::to_vec(&wire)
            .map_err(|_| protocol("catalog.person_works.cursor_encode"))?;
        let token = format!("pw1.{}", encode_url_safe_base64(&payload));
        if token.len() > PERSON_CURSOR_LIMIT {
            return Err(invalid("catalog.person_works.cursor_size"));
        }
        Ok(token)
    }

    pub fn decode_person_works_cursor(
        token: &str,
    ) -> Result<Option<CatalogPersonWorksCursor>, CoreError> {
        if token.is_empty() {
            return Ok(None);
        }
        if token.len() > PERSON_CURSOR_LIMIT {
            return Err(invalid("catalog.person_works.cursor"));
        }
        let encoded = token
            .strip_prefix("pw1.")
            .ok_or_else(|| invalid("catalog.person_works.cursor"))?;
        let payload = decode_url_safe_base64(encoded)
            .filter(|bytes| encode_url_safe_base64(bytes) == encoded)
            .ok_or_else(|| invalid("catalog.person_works.cursor"))?;
        let wire: PersonWorksCursorWire =
            serde_json::from_slice(&payload).map_err(|_| invalid("catalog.person_works.cursor"))?;
        let cursor = CatalogPersonWorksCursor {
            version: wire.version,
            user_id: wire.user_id,
            next_cursor: wire.next_cursor,
            tab: wire.tab,
        };
        valid_person_works_cursor(&cursor, true)?;
        Ok(Some(cursor))
    }

    /// Applies Go Core's safety rules before emitting a page continuation.
    pub fn build_person_works_page(
        result: &CatalogPersonWorksResult,
        user_id: &str,
        previous_cursor: Option<&CatalogPersonWorksCursor>,
        tab: &CatalogPersonWorksTab,
    ) -> Result<CatalogPersonWorksPage, CoreError> {
        if !valid_person_id(user_id)
            || !valid_person_works_tab(tab)
            || previous_cursor
                .is_some_and(|previous| previous.user_id != user_id || previous.tab != *tab)
        {
            return Err(invalid("catalog.person_works.page"));
        }
        validate_person_works_items(&result.items)?;
        let mut page = CatalogPersonWorksPage {
            items: result.items.clone(),
            has_more: result.has_more,
            cursor: String::new(),
        };
        if result.has_more {
            if result.next_cursor.is_empty()
                || result.items.is_empty()
                || previous_cursor
                    .is_some_and(|previous| previous.next_cursor == result.next_cursor)
            {
                return Err(protocol("catalog.person_works.cursor_progress"));
            }
            page.cursor = Self::encode_person_works_cursor(&CatalogPersonWorksCursor {
                version: 1,
                user_id: user_id.to_owned(),
                next_cursor: result.next_cursor.clone(),
                tab: tab.clone(),
            })?;
        }
        Ok(page)
    }

    pub fn resolve_short_filter_options(
        options: &CatalogShortFilterOptions,
    ) -> Result<CatalogShortFilterResolvedOptions, CoreError> {
        let mut selections = normalize_short_filter_selections(&options.selections)?;
        let mut offset = 0;
        let mut seen = Vec::new();
        let mut session = String::new();
        if let Some(cursor) = Self::decode_short_filter_cursor(&options.cursor)? {
            if !selections.is_empty() && selections != cursor.selections {
                return Err(invalid("catalog.short_filter.cursor_binding"));
            }
            selections = cursor.selections;
            offset = cursor.offset;
            seen = cursor.seen;
            session = cursor.session;
        }
        short_filter_scene(short_filter_genre(&selections))?;
        Ok(CatalogShortFilterResolvedOptions {
            selections,
            offset,
            seen,
            session,
        })
    }

    pub fn encode_short_filter_cursor(
        cursor: &CatalogShortFilterCursor,
    ) -> Result<String, CoreError> {
        validate_short_filter_cursor(cursor, false)?;
        let token = format!(
            "sf1.{}",
            encode_url_safe_base64(
                &serde_json::to_vec(cursor)
                    .map_err(|_| protocol("catalog.short_filter.cursor_encode"))?
            )
        );
        if token.len() > SHORT_FILTER_CURSOR_LIMIT {
            return Err(invalid("catalog.short_filter.cursor_size"));
        }
        Ok(token)
    }

    pub fn decode_short_filter_cursor(
        token: &str,
    ) -> Result<Option<CatalogShortFilterCursor>, CoreError> {
        if token.is_empty() {
            return Ok(None);
        }
        if token.len() > SHORT_FILTER_CURSOR_LIMIT {
            return Err(invalid("catalog.short_filter.cursor"));
        }
        let encoded = token
            .strip_prefix("sf1.")
            .ok_or_else(|| invalid("catalog.short_filter.cursor"))?;
        let payload = decode_url_safe_base64(encoded)
            .filter(|bytes| encode_url_safe_base64(bytes) == encoded)
            .ok_or_else(|| invalid("catalog.short_filter.cursor"))?;
        let cursor: CatalogShortFilterCursor =
            serde_json::from_slice(&payload).map_err(|_| invalid("catalog.short_filter.cursor"))?;
        validate_short_filter_cursor(&cursor, true)?;
        Ok(Some(cursor))
    }

    pub fn build_short_filter_panel_request(
        &self,
        profile: &DeviceProfile,
        genre: &str,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        let scene = short_filter_scene(genre)?;
        if timestamp_ms == 0 {
            return Err(invalid("catalog.short_filter.panel.clock"));
        }
        let body = serde_json::to_vec(&serde_json::json!({
            "req_scene": scene,
            "need_selector_panel": false,
            "req_type": "only_panel"
        }))
        .map_err(|_| protocol("catalog.short_filter.panel.body"))?;
        self.build_distribution_post(
            SHORT_FILTER_PATH,
            self.device_query_pairs(profile)?,
            profile,
            timestamp_ms,
            request_nonce,
            body,
        )
    }

    pub fn build_short_filter_request(
        &self,
        profile: &DeviceProfile,
        resolved: &CatalogShortFilterResolvedOptions,
        timestamp_ms: u64,
        request_nonce: u32,
    ) -> Result<HttpRequest, CoreError> {
        let selections = normalize_short_filter_selections(&resolved.selections)?;
        let offset = resolved.offset;
        let seen = &resolved.seen;
        let session = resolved.session.as_str();
        if offset > SHORT_FILTER_OFFSET_LIMIT
            || seen.len() > SHORT_FILTER_SEEN_LIMIT
            || session.len() > SHORT_FILTER_SESSION_LIMIT
            || has_control_chars(session)
            || timestamp_ms == 0
        {
            return Err(invalid("catalog.short_filter.request"));
        }
        for id in seen {
            if !valid_catalog_series_id(id) || id == "0" {
                return Err(invalid("catalog.short_filter.seen_id"));
            }
        }
        let scene = short_filter_scene(short_filter_genre(&selections))?;
        let mut select_items = BTreeMap::new();
        for key in SHORT_FILTER_KEYS {
            select_items.insert(
                key.to_owned(),
                selections.get(key).cloned().unwrap_or_default(),
            );
        }
        let body = serde_json::to_vec(&serde_json::json!({
            "filter_ids": seen.join(","),
            "req_scene": scene,
            "offset": offset,
            "limit": SHORT_FILTER_ITEM_LIMIT,
            "need_selector_panel": false,
            "select_items": select_items,
            "session_id": session,
            "req_type": "only_content"
        }))
        .map_err(|_| protocol("catalog.short_filter.body"))?;
        self.build_distribution_post(
            SHORT_FILTER_PATH,
            self.device_query_pairs(profile)?,
            profile,
            timestamp_ms,
            request_nonce,
            body,
        )
    }

    pub fn parse_short_filter_response(
        &self,
        status_code: u16,
        body: &[u8],
    ) -> Result<CatalogShortFilterResult, CoreError> {
        check_response(status_code, body, "catalog.short_filter.parse")?;
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.short_filter.decode"))?;
        if !root.is_object() {
            return Err(protocol("catalog.short_filter.envelope"));
        }
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.short_filter.service_code"));
        }
        let data = root
            .get("data")
            .and_then(Value::as_object)
            .ok_or_else(|| protocol("catalog.short_filter.data"))?;
        let next = bounded_wire_int(
            data.get("next_offset"),
            SHORT_FILTER_OFFSET_LIMIT as i64,
            "catalog.short_filter.next_offset",
        )?;
        let next_offset =
            usize::try_from(next).map_err(|_| protocol("catalog.short_filter.next_offset"))?;
        let has_more = bool_value(data.get("has_more"), "catalog.short_filter.has_more")?;
        let session_id = wire_string(data.get("session_id"))?;
        if session_id.len() > SHORT_FILTER_SESSION_LIMIT || has_control_chars(&session_id) {
            return Err(protocol("catalog.short_filter.session"));
        }
        let raw_rows = bounded_object_array(
            data.get("selector_rows"),
            SHORT_FILTER_ROW_LIMIT,
            "catalog.short_filter.rows",
        )?;
        let mut rows = Vec::with_capacity(raw_rows.len());
        for raw in raw_rows {
            let object = raw
                .as_object()
                .ok_or_else(|| protocol("catalog.short_filter.row"))?;
            let key = strict_optional_text(object.get("type"), "catalog.short_filter.row_key")?;
            let name =
                strict_optional_text(object.get("row_name"), "catalog.short_filter.row_name")?;
            let raw_options = bounded_object_array(
                object.get("items"),
                SHORT_FILTER_OPTION_LIMIT,
                "catalog.short_filter.options",
            )?;
            let mut options = Vec::with_capacity(raw_options.len());
            for raw_option in raw_options {
                let option = raw_option
                    .as_object()
                    .ok_or_else(|| protocol("catalog.short_filter.option"))?;
                let option_name = strict_optional_text(
                    option.get("show_name"),
                    "catalog.short_filter.option_name",
                )?;
                let value = wire_string(option.get("selector_item_id"))?;
                if !value.is_empty() && !option_name.trim().is_empty() {
                    options.push(CatalogShortFilterOption {
                        name: option_name,
                        value,
                    });
                }
            }
            if !key.is_empty() {
                rows.push(CatalogShortFilterRow { key, name, options });
            }
        }
        let raw_items = bounded_object_array(
            data.get("video_data"),
            SHORT_FILTER_ITEM_LIMIT,
            "catalog.short_filter.items",
        )?;
        let mut items = Vec::with_capacity(raw_items.len());
        for raw in raw_items {
            let object = raw
                .as_object()
                .ok_or_else(|| protocol("catalog.short_filter.item"))?;
            let id = preferred_wire_string(object.get("series_id_str"), object.get("series_id"))?;
            let id = if id.is_empty() {
                wire_string(object.get("vid"))?
            } else {
                id
            };
            let title = preferred_text(
                object.get("series_title"),
                object.get("title"),
                "catalog.short_filter.title",
            )?
            .trim()
            .to_owned();
            if id.is_empty() || title.is_empty() {
                continue;
            }
            if !valid_catalog_series_id(&id)
                || id == "0"
                || title.len() > 512
                || has_control_chars(&title)
            {
                return Err(protocol("catalog.short_filter.identity"));
            }
            let description = strict_optional_text(
                object.get("series_intro"),
                "catalog.short_filter.description",
            )?
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
            let cover_url = preferred_text(
                object.get("series_cover"),
                object.get("cover"),
                "catalog.short_filter.cover",
            )?
            .trim()
            .to_owned();
            validate_season_cover_url(&cover_url)?;
            let episode_count = bounded_wire_int(
                object.get("episode_cnt"),
                100_000,
                "catalog.short_filter.episode_count",
            )?;
            if description.len() > 4096 || has_control_chars(&description) {
                return Err(protocol("catalog.short_filter.description"));
            }
            items.push(CatalogItem {
                id,
                title,
                description,
                cover_url: cover_url.clone(),
                cover_expires_at: cover_expiry(&cover_url).unwrap_or_default(),
                episode_count,
            });
        }
        Ok(CatalogShortFilterResult {
            rows,
            items,
            next_offset,
            has_more,
            session_id,
        })
    }

    pub fn build_short_filter_page(
        result: &CatalogShortFilterResult,
        resolved: &CatalogShortFilterResolvedOptions,
    ) -> Result<CatalogShortFilterPage, CoreError> {
        let mut page = CatalogShortFilterPage {
            items: result.items.clone(),
            has_more: result.has_more,
            cursor: String::new(),
        };
        if result.has_more {
            if result.next_offset <= resolved.offset
                || result.next_offset > SHORT_FILTER_OFFSET_LIMIT
                || page.items.is_empty()
            {
                return Err(protocol("catalog.short_filter.cursor_progress"));
            }
            let session = if result.session_id.is_empty() {
                resolved.session.clone()
            } else {
                result.session_id.clone()
            };
            if session.is_empty()
                || session.len() > SHORT_FILTER_SESSION_LIMIT
                || has_control_chars(&session)
            {
                return Err(protocol("catalog.short_filter.cursor_session"));
            }
            let mut seen = resolved.seen.clone();
            for item in &page.items {
                if !seen.iter().any(|id| id == &item.id) {
                    seen.push(item.id.clone());
                }
            }
            let mut unique = HashSet::with_capacity(seen.len());
            seen.retain(|id| unique.insert(id.clone()));
            if seen.len() > SHORT_FILTER_SEEN_LIMIT {
                return Err(CoreError::new(
                    ErrorCode::ContentUnavailable,
                    "catalog.short_filter.cursor_history",
                ));
            }
            page.cursor = Self::encode_short_filter_cursor(&CatalogShortFilterCursor {
                version: 1,
                offset: result.next_offset,
                seen,
                session,
                selections: resolved.selections.clone(),
            })?;
        }
        Ok(page)
    }

    fn build_distribution_post(
        &self,
        path: &str,
        mut pairs: Vec<(String, String)>,
        profile: &DeviceProfile,
        timestamp_ms: u64,
        request_nonce: u32,
        body: Vec<u8>,
    ) -> Result<HttpRequest, CoreError> {
        if timestamp_ms == 0 || request_nonce > i32::MAX as u32 {
            return Err(invalid("catalog.request.clock"));
        }
        let origin = if self.distribution_origin.trim().is_empty() {
            DEFAULT_API_ORIGIN
        } else {
            self.distribution_origin.trim().trim_end_matches('/')
        };
        let parsed =
            parse_absolute_url(origin).ok_or_else(|| invalid("catalog.distribution_origin"))?;
        if parsed.scheme != "https" || parsed.path != "/" || !parsed.query.is_empty() {
            return Err(invalid("catalog.distribution_origin"));
        }
        pairs.extend([
            ("ts".to_owned(), (timestamp_ms / 1000).to_string()),
            ("_rticket".to_owned(), timestamp_ms.to_string()),
        ]);
        let query = pairs
            .iter()
            .map(|(key, value)| format!("{}={}", encode_component(key), encode_component(value)))
            .collect::<Vec<_>>()
            .join("&");
        let device = &profile.device;
        let digest = Md5::digest(&body);
        let stub = digest
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>();
        let mut headers = vec![
            (
                "Accept".to_owned(),
                "application/json; charset=utf-8,application/x-protobuf".to_owned(),
            ),
            ("X-Xs-From-Web".to_owned(), "0".to_owned()),
            (
                "x-vc-bdturing-sdk-version".to_owned(),
                "3.7.2.cn".to_owned(),
            ),
            (
                "User-Agent".to_owned(),
                format!(
                    "com.phoenix.read/73932 (Linux; U; Android {}; zh_CN; {}; Build/{}; Cronet/TTNetVersion:8d40f833 2026-03-03 QuicVersion:21ac1950 2025-11-18)",
                    device.os_version, device.model, device.build
                ),
            ),
            (
                "X-Reading-Request".to_owned(),
                format!("{timestamp_ms}-{request_nonce}"),
            ),
            ("x-ss-dp".to_owned(), "8662".to_owned()),
            ("lc".to_owned(), "101".to_owned()),
            (
                "Content-Type".to_owned(),
                "application/json; charset=UTF-8".to_owned(),
            ),
            ("x-ss-stub".to_owned(), stub),
        ];
        if !profile.ttreq.is_empty() {
            headers.push(("Cookie".to_owned(), format!(
                "passport_csrf_token=; passport_csrf_token_default=; store-region={}; store-region-src={}; install_id={}; ttreq={}",
                profile.store_region, profile.store_region_src, profile.install_id, profile.ttreq
            )));
        }
        Ok(HttpRequest {
            method: "POST".to_owned(),
            url: format!("{origin}{path}?{query}"),
            headers,
            body: Some(body),
            signed: true,
        })
    }
}

fn valid_person_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= PERSON_ID_LIMIT
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && value.bytes().any(|byte| byte != b'0')
}

fn valid_person_works_tab(tab: &CatalogPersonWorksTab) -> bool {
    (0..=1000).contains(&tab.tab) && (0..=1000).contains(&tab.sub)
}

fn valid_person_works_cursor(
    cursor: &CatalogPersonWorksCursor,
    continuation: bool,
) -> Result<(), CoreError> {
    if cursor.version != 1
        || !valid_person_id(&cursor.user_id)
        || cursor.next_cursor.is_empty()
        || cursor.next_cursor.len() > PERSON_NEXT_CURSOR_LIMIT
        || has_control_chars(&cursor.next_cursor)
        || !valid_person_works_tab(&cursor.tab)
        || (continuation && cursor.next_cursor.is_empty())
    {
        return Err(invalid("catalog.person_works.cursor"));
    }
    Ok(())
}

fn person_tab_number(value: Option<&Value>) -> Result<i64, CoreError> {
    let text = wire_string(value)?;
    if text.is_empty() {
        return Err(protocol("catalog.person_works.tabs.number"));
    }
    let number = text
        .parse::<i64>()
        .map_err(|_| protocol("catalog.person_works.tabs.number"))?;
    if !(0..=1000).contains(&number) {
        return Err(protocol("catalog.person_works.tabs.number"));
    }
    Ok(number)
}

fn parse_person_text_rows(value: Option<&Value>, op: &str) -> Result<Vec<String>, CoreError> {
    let rows = bounded_object_array(value, PERSON_TAG_LIMIT, op)?;
    let mut output = Vec::with_capacity(rows.len());
    for row in rows {
        let object = row.as_object().ok_or_else(|| protocol(op))?;
        let text = strict_optional_text(object.get("text"), op)?
            .trim()
            .to_owned();
        if !text.is_empty() {
            if text.len() > PERSON_TEXT_LIMIT || has_control_chars(&text) {
                return Err(protocol(op));
            }
            output.push(text);
        }
    }
    Ok(output)
}

fn optional_object<'a>(
    value: Option<&'a Value>,
    op: &str,
) -> Result<Option<&'a serde_json::Map<String, Value>>, CoreError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(object)) => Ok(Some(object)),
        _ => Err(protocol(op)),
    }
}

fn bounded_object_array(
    value: Option<&Value>,
    limit: usize,
    op: &str,
) -> Result<Vec<Value>, CoreError> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(rows)) if rows.len() <= limit => {
            if rows.iter().any(|row| !row.is_object()) {
                return Err(protocol(op));
            }
            Ok(rows.clone())
        }
        Some(Value::Array(_)) => Err(protocol(op)),
        _ => Err(protocol(op)),
    }
}

fn normalize_short_filter_selections(
    selections: &BTreeMap<String, Vec<String>>,
) -> Result<BTreeMap<String, Vec<String>>, CoreError> {
    if selections.len() > SHORT_FILTER_SELECTION_LIMIT {
        return Err(invalid("catalog.short_filter.selections_count"));
    }
    let mut normalized = BTreeMap::new();
    for (key, values) in selections {
        if !SHORT_FILTER_KEYS.contains(&key.as_str()) || values.len() > 20 {
            return Err(invalid("catalog.short_filter.selection_key"));
        }
        let mut out: Vec<String> = Vec::with_capacity(values.len());
        for raw in values {
            let value = raw.trim();
            if value.is_empty()
                || value.len() > SHORT_FILTER_VALUE_LIMIT
                || has_control_chars(value)
            {
                return Err(invalid("catalog.short_filter.selection_value"));
            }
            if out.iter().any(|existing| existing == value) {
                return Err(invalid("catalog.short_filter.duplicate_value"));
            }
            out.push(value.to_owned());
        }
        if !out.is_empty() {
            normalized.insert(key.clone(), out);
        }
    }
    if normalized
        .get("genre")
        .is_some_and(|values| values.len() > 1)
    {
        return Err(invalid("catalog.short_filter.genre"));
    }
    Ok(normalized)
}

fn short_filter_genre(selections: &BTreeMap<String, Vec<String>>) -> &str {
    selections
        .get("genre")
        .and_then(|values| (values.len() == 1).then(|| values[0].as_str()))
        .unwrap_or("")
}

fn short_filter_scene(genre: &str) -> Result<&'static str, CoreError> {
    match genre {
        "" | "short_play" => Ok("default"),
        "comic_series" => Ok("comic_series"),
        "ai_series" => Ok("ai_series"),
        _ => Err(invalid("catalog.short_filter.genre")),
    }
}

fn validate_short_filter_cursor(
    cursor: &CatalogShortFilterCursor,
    continuation: bool,
) -> Result<(), CoreError> {
    let normalized = normalize_short_filter_selections(&cursor.selections)?;
    let mut seen_ids = HashSet::with_capacity(cursor.seen.len());
    if cursor.version != 1
        || cursor.offset > SHORT_FILTER_OFFSET_LIMIT
        || (continuation && cursor.offset == 0)
        || cursor.seen.is_empty()
        || cursor.seen.len() > SHORT_FILTER_SEEN_LIMIT
        || cursor.session.is_empty()
        || cursor.session.len() > SHORT_FILTER_SESSION_LIMIT
        || has_control_chars(&cursor.session)
        || normalized != cursor.selections
    {
        return Err(invalid("catalog.short_filter.cursor"));
    }
    for id in &cursor.seen {
        if !valid_catalog_series_id(id) || id == "0" || !seen_ids.insert(id.as_str()) {
            return Err(invalid("catalog.short_filter.cursor_seen"));
        }
    }
    Ok(())
}

fn validate_person_works_items(items: &[CatalogPersonWork]) -> Result<(), CoreError> {
    if items.len() > PERSON_ITEMS_LIMIT {
        return Err(protocol("catalog.person_works.items_limit"));
    }
    let mut seen = HashSet::with_capacity(items.len());
    for item in items {
        if !valid_catalog_series_id(&item.series_id)
            || item.series_id == "0"
            || !seen.insert(item.series_id.as_str())
            || item.title.trim().is_empty()
            || item.title.len() > PERSON_TEXT_LIMIT
            || item.description.len() > 4096
            || item.tags.len() > PERSON_TAG_LIMIT
            || item.episode_count < 0
            || item.episode_count > 100_000
            || item.heat < 0
            || item.plays < 0
            || has_control_chars(&item.title)
            || has_control_chars(&item.description)
        {
            return Err(protocol("catalog.person_works.item"));
        }
        validate_season_cover_url(&item.cover_url)
            .map_err(|_| protocol("catalog.person_works.cover"))?;
        for tag in &item.tags {
            if tag.trim().is_empty() || tag.len() > PERSON_TEXT_LIMIT || has_control_chars(tag) {
                return Err(protocol("catalog.person_works.tag"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod post_m8_query_escape_regressions {
    use super::*;
    use serde_json::json;

    #[test]
    fn query_component_matches_go_query_escape_for_reserved_bytes() {
        assert_eq!(encode_component("a b! *'()~"), "a+b%21+%2A%27%28%29~");
        assert_eq!(encode_component("中文"), "%E4%B8%AD%E6%96%87");
    }

    #[test]
    fn discover_video_sets_cover_expiry_and_propagates_bad_episode_counts()
    -> Result<(), Box<dyn std::error::Error>> {
        let cover = "https://cover.invalid/path.jpg?x-expires=1735689600";
        let malformed = json!({
            "series_id_str": "123456",
            "title": "Synthetic",
            "cover": cover,
            "episode_cnt": {"unexpected": true}
        });
        assert!(append_discover_video(&malformed, &mut Vec::new()).is_err());

        let valid = json!({
            "series_id_str": "123456",
            "title": "Synthetic",
            "cover": cover,
            "episode_cnt": "2"
        });
        let mut items = Vec::new();
        append_discover_video(&valid, &mut items)?;
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].cover_expires_at,
            cover_expiry(cover).ok_or("missing parsed expiry")?
        );
        assert_eq!(items[0].episode_count, 2);
        Ok(())
    }
}
