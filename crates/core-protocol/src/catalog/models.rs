
const DEFAULT_API_ORIGIN: &str = "https://api5-normal-sinfonlinea.fqnovel.com";
const ALBUM_PATH: &str = "/novel/player/album_detail/v1/";
const CATALOG_ALBUM_ENTRY_LIMIT: usize = 2_000;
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
const CATEGORY_ITEM_LIMIT: usize = 100;
const CATEGORY_TAB_LIMIT: usize = 10;
const CATEGORY_FILTER_GROUP_LIMIT: usize = 4;
const CATEGORY_FILTER_OPTION_LIMIT: usize = 100;
const CATEGORY_CURSOR_LIMIT: usize = 2048;
const CATEGORY_OFFSET_LIMIT: usize = 100_000;
const CATEGORY_TEXT_LIMIT: usize = 512;

const RANK_GROUP_LIMIT: usize = 100;
const RANK_ITEM_LIMIT: usize = 100;
// The rank endpoint has an 8 MiB response cap. Permit realistic catalog metadata
// trees while keeping the preflight allocation/CPU and recursive walk explicitly bounded.
const RANK_TREE_NODE_LIMIT: usize = 131_072;
const RANK_TREE_DEPTH_LIMIT: usize = 32;
const RANK_OFFSET_LIMIT: i64 = 100_000;
const RANK_DEFAULT_CELL_ID: &str = "7224069876808155173";

const SHORT_RANK_PATH: &str = "/reading/bookapi/bookmall/cell/change/v1/";
const SHORT_RANK_CELL_ID: &str = "7470092475068071998";
const SHORT_RANK_ACTORS: &str = "ranklist_celebrity";
const SHORT_RANK_OFFSET_LIMIT: usize = 100_000;
const SHORT_RANK_SEEN_LIMIT: usize = 300;
const SHORT_RANK_SESSION_LIMIT: usize = 256;
const SHORT_RANK_CURSOR_LIMIT: usize = 16 * 1024;
const SHORT_RANK_ITEM_LIMIT: usize = 100;
const SHORT_RANK_SELECTOR_LIMIT: usize = 40;
const SHORT_RANK_TOTAL_BOARD_LIMIT: usize = 256;
const SHORT_RANK_TOTAL_DETAIL_LIMIT: usize = 1000;
const SHORT_RANK_TEXT_LIMIT: usize = 512;
const SHORT_RANK_INTRO_LIMIT: usize = 2048;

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
const DISCOVER_ITEM_LIMIT: usize = 200;
const DISCOVER_AUXILIARY_LIMIT: usize = 100;
const DISCOVER_DEPTH_LIMIT: usize = 12;
const DISCOVER_AGGREGATE_LIMIT: usize = 4_096;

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
const SERIES_RECOMMENDATIONS_TOTAL_ROW_LIMIT: usize = 500;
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
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_episode_collection: bool,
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
