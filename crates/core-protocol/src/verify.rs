//! Offline fixture verifier for M2 protocol contracts.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::catalog::{
    CatalogAlbum, CatalogCategoryLandingCursor, CatalogCategoryLandingOptions,
    CatalogCategoryLandingRequestOptions, CatalogDiscoverContinuation, CatalogRankRowsOptions,
    CatalogShortRankOptions, CatalogShortRankResolvedOptions, V103CatalogProtocol,
};
use crate::device::{is_v103_device_rejection, parse_registration_response};
use crate::signing::{SigningFamily, classify_signing_family, validate_timestamp_query};
use crate::transport::TransportLimits;
use core_model::{CatalogSearchOptions, DeviceProfile};

/// Verifies synthetic/de-identified M2 fixtures. No fixture contains live IDs,
/// device tokens, cookies, signature outputs, or cryptographic key material.
pub fn verify_m2(directory: &Path) -> Result<(), Box<dyn Error>> {
    let defaults: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("transport_defaults.json"),
    )?)?;
    let limits = TransportLimits::default();
    if defaults["request_timeout_ms"].as_u64() != Some(limits.request_timeout_ms)
        || defaults["max_response_body_bytes"].as_u64()
            != Some(limits.max_response_body_bytes as u64)
        || defaults["max_request_body_bytes"].as_u64() != Some(limits.max_request_body_bytes as u64)
        || defaults["max_concurrent_requests"].as_u64()
            != Some(limits.max_concurrent_requests as u64)
        || defaults["request_budget"].as_u64() != Some(8)
        || defaults["max_redirects"].as_u64() != Some(limits.max_redirects as u64)
    {
        return Err("M2 transport defaults differ from the Go Core contract".into());
    }

    let registrations: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("registration_responses.json"),
    )?)?;
    let rows = registrations
        .as_array()
        .ok_or("registration fixture must be an array")?;
    if rows.is_empty() {
        return Err("registration fixture must not be empty".into());
    }
    for row in rows {
        let status = row["status"]
            .as_u64()
            .ok_or("registration status missing")? as u16;
        let body = row["body"].as_str().ok_or("registration body missing")?;
        parse_registration_response(status, body.as_bytes())?;
    }

    let rejections: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("device_rejections.json"),
    )?)?;
    for row in rejections
        .as_array()
        .ok_or("device rejection fixture must be an array")?
    {
        let status = row["status"].as_u64().ok_or("rejection status missing")? as u16;
        let body = row["body"].as_str().ok_or("rejection body missing")?;
        let actual = is_v103_device_rejection(status, body.as_bytes());
        if actual
            != row["rejected"]
                .as_bool()
                .ok_or("rejection expectation missing")?
        {
            return Err("typed device-rejection fixture mismatch".into());
        }
    }

    let signing: Value =
        serde_json::from_str(&fs::read_to_string(directory.join("signing_vectors.json"))?)?;
    for row in signing
        .as_array()
        .ok_or("signing fixture must be an array")?
    {
        let family = match row["family"].as_str().ok_or("signing family missing")? {
            "legacy" => SigningFamily::Legacy,
            "mobile_sign_v3" => SigningFamily::MobileSignV3,
            "playback_v5" => SigningFamily::PlaybackV5,
            _ => return Err("unknown synthetic signing family".into()),
        };
        let url = row["url"].as_str().ok_or("signing URL missing")?;
        let expected = row["valid"]
            .as_bool()
            .ok_or("signing expectation missing")?;
        if validate_timestamp_query(family, url).is_ok() != expected {
            return Err("synthetic signing timestamp vector mismatch".into());
        }
        if let Some(method) = row["method"].as_str() {
            let expected_route = row["route_family"].as_str();
            let actual_route = classify_signing_family(method, url).map(|actual| match actual {
                SigningFamily::Legacy => "legacy",
                SigningFamily::MobileSignV3 => "mobile_sign_v3",
                SigningFamily::PlaybackV5 => "playback_v5",
            });
            if actual_route != expected_route {
                return Err("synthetic signing route-family vector mismatch".into());
            }
        }
    }

    println!(
        "M2 verification passed: transport defaults, registration parsing, typed device rejection and synthetic signing query vectors."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::verify_m2;
    use std::path::PathBuf;

    #[test]
    fn verifies_checked_in_m2_fixtures() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m2");
        let result = verify_m2(&directory);
        assert!(result.is_ok(), "M2 fixture verification failed");
    }
}

/// Verifies the fixture-backed M3 catalog/search, discovery/category/ranking,
/// series detail/batch, person/filter and Danmaku protocol contracts.
pub fn verify_m3(directory: &Path) -> Result<(), Box<dyn Error>> {
    let protocol = V103CatalogProtocol::default();
    let profile: DeviceProfile = serde_json::from_str(&fs::read_to_string(
        directory.join("registered_device_profile.json"),
    )?)?;
    profile
        .validate()
        .map_err(|error| std::io::Error::other(error.to_string()))?;

    let search_body = fs::read(directory.join("catalog_search_response.json"))?;
    let search_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("catalog_search_expected.json"),
    )?)?;
    let search_page = protocol.parse_search_response(200, &search_body)?;
    if serde_json::to_value(search_page)? != search_expected {
        return Err("M3 search fixture does not match its golden response".into());
    }

    let suggestions_body = fs::read(directory.join("search_suggestions_response.json"))?;
    let suggestions_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("search_suggestions_expected.json"),
    )?)?;
    let suggestions = protocol.parse_search_suggestions_response(200, &suggestions_body)?;
    if serde_json::to_value(suggestions)? != suggestions_expected {
        return Err("M3 suggestions fixture does not match its golden response".into());
    }

    let cues_body = fs::read(directory.join("search_cues_response.json"))?;
    let cues_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("search_cues_expected.json"),
    )?)?;
    let cues = protocol.parse_search_cues_response(200, &cues_body)?;
    if serde_json::to_value(cues)? != cues_expected {
        return Err("M3 cues fixture does not match its golden response".into());
    }

    let fallback_body = fs::read(directory.join("search_suggestions_fallback_response.json"))?;
    let fallback_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("search_suggestions_fallback_expected.json"),
    )?)?;
    let fallback = protocol.parse_search_suggestions_response(200, &fallback_body)?;
    if serde_json::to_value(fallback)? != fallback_expected {
        return Err("M3 plain search-suggestion fallback did not match its Golden fixture".into());
    }

    let numeric_id_body = fs::read(directory.join("catalog_search_numeric_id_response.json"))?;
    let numeric_id_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("catalog_search_numeric_id_expected.json"),
    )?)?;
    let numeric_id_page = protocol.parse_search_response(200, &numeric_id_body)?;
    if serde_json::to_value(numeric_id_page)? != numeric_id_expected {
        return Err("M3 numeric search ID fixture did not match its Golden response".into());
    }

    let service_error = fs::read(directory.join("search_service_error_response.json"))?;
    if protocol.parse_search_response(200, &service_error).is_ok() {
        return Err("M3 search service error fixture was accepted".into());
    }
    let malformed_cues = fs::read(directory.join("search_cues_malformed_response.json"))?;
    if protocol
        .parse_search_cues_response(200, &malformed_cues)
        .is_ok()
    {
        return Err("M3 malformed search-cue fixture was accepted".into());
    }

    let options = CatalogSearchOptions {
        query: " 合成搜索 ".to_owned(),
        cursor: "20".to_owned(),
        page_size: 25,
        filters: Some(vec![
            "content_type_short_play".to_owned(),
            "content_type_short_play".to_owned(),
            "search_range_unread".to_owned(),
        ]),
    };
    let search_request =
        protocol.build_search_request(&profile, &options, 1_796_292_672_000, 123)?;
    if !search_request
        .url
        .starts_with("https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v?")
        || !search_request
            .url
            .contains("query=%E5%90%88%E6%88%90%E6%90%9C%E7%B4%A2")
        || !search_request.url.contains("offset=20")
        || !search_request
            .url
            .contains("selected_items=content_type_short_play%2Csearch_range_unread")
        || !search_request.signed
    {
        return Err("M3 search request shape or filter normalization mismatch".into());
    }
    let suggestion_request =
        protocol.build_search_suggestions_request(&profile, " 合成 ", 1_796_292_672_000, 124)?;
    let cues_request = protocol.build_search_cues_request(&profile, 1_796_292_672_000, 125)?;
    if !suggestion_request
        .url
        .contains("/reading/bookapi/search/suggest/v1/?")
        || !suggestion_request.url.contains("q=%E5%90%88%E6%88%90")
        || !cues_request
            .url
            .contains("/reading/bookapi/search/cue/v1/?")
        || !cues_request.url.contains("cue_type=1")
        || !suggestion_request.signed
        || !cues_request.signed
    {
        return Err("M3 suggestion/cue request route mismatch".into());
    }

    verify_m3_series_detail(directory, &protocol, &profile)?;
    verify_m3_series_batch(directory, &protocol, &profile)?;

    let seasons_body = fs::read(directory.join("series_seasons_response.json"))?;
    let seasons_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("series_seasons_expected.json"),
    )?)?;
    let seasons = protocol.parse_series_seasons_response(200, &seasons_body)?;
    if serde_json::to_value(seasons)? != seasons_expected {
        return Err("M3 series-seasons fixture does not match its golden response".into());
    }
    let seasons_request = protocol.build_series_seasons_request(
        &profile,
        "7100000000000701",
        "9c858901-8a57-4791-81fe-4c455b099bc9",
        1_796_382_733_456,
        126,
    )?;
    if !seasons_request.url.contains("/reading/bookapi/plan/v1/?")
        || !seasons_request.url.contains("book_id=7100000000000701")
        || !seasons_request.url.contains("filter_ids=7100000000000701")
        || !seasons_request.url.contains("user_is_login=0")
        || !seasons_request.signed
    {
        return Err("M3 series-seasons request route or query mismatch".into());
    }

    let recommendations_body = fs::read(directory.join("series_recommendations_response.json"))?;
    let recommendations_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("series_recommendations_expected.json"),
    )?)?;
    let recommendations =
        protocol.parse_series_recommendations_response(200, &recommendations_body)?;
    if serde_json::to_value(recommendations)? != recommendations_expected {
        return Err("M3 series-recommendations fixture does not match its golden response".into());
    }
    let recommendations_request = protocol.build_series_recommendations_request(
        &profile,
        "7100000000000701",
        "9c858901-8a57-4791-81fe-4c455b099bc9",
        1_796_382_733_456,
        127,
    )?;
    if !recommendations_request
        .url
        .contains("/reading/bookapi/plan/v1/?")
        || !recommendations_request
            .url
            .contains("from=select_panel_recommend")
        || !recommendations_request
            .url
            .contains("book_id=7100000000000701")
        || !recommendations_request.url.contains("user_is_login=0")
        || !recommendations_request.signed
    {
        return Err("M3 series-recommendations request route or query mismatch".into());
    }

    let album_body = fs::read(directory.join("catalog_album_response.json"))?;
    let album_expected: CatalogAlbum = serde_json::from_str(&fs::read_to_string(
        directory.join("catalog_album_expected.json"),
    )?)?;
    let album = protocol.parse_album_response(200, &album_body, "7100000000000801")?;
    if album != album_expected {
        return Err("M3 album fixture does not match its Go-compatible Golden response".into());
    }
    let album_request =
        protocol.build_album_request(&profile, "7100000000000801", 1_796_382_733_456, 129)?;
    let album_request_body = album_request
        .body
        .as_deref()
        .ok_or("M3 album request body is missing")?;
    let album_request_json: Value = serde_json::from_slice(album_request_body)?;
    if album_request.method != "POST"
        || !album_request
            .url
            .contains("/novel/player/album_detail/v1/?")
        || !album_request
            .url
            .ends_with("ts=1796382733&_rticket=1796382733456")
        || album_request_json["album_id"] != "7100000000000801"
        || album_request_json["biz_param"]["video_platform"] != 3
        || album_request_json["need_video_detail_info"] != true
        || album_request_json["series_ids"] != serde_json::json!([])
        || !album_request.signed
        || !album_request
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("x-ss-stub"))
    {
        return Err("M3 album request shape, body, or signature metadata mismatch".into());
    }
    let fallback_album_body = fs::read(directory.join("catalog_album_fallback_response.json"))?;
    let fallback_album =
        protocol.parse_album_response(200, &fallback_album_body, "7100000000000801")?;
    if fallback_album.seasons.len() != 1
        || fallback_album.seasons[0].series_id != "7100000000000804"
    {
        return Err("M3 album video_list fallback fixture mismatch".into());
    }

    let hot_search_body = fs::read(directory.join("hot_search_response.json"))?;
    let hot_search_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("hot_search_expected.json"),
    )?)?;
    let hot_search = protocol.parse_hot_search_response(200, &hot_search_body)?;
    if serde_json::to_value(hot_search)? != hot_search_expected {
        return Err("M3 hot-search fixture does not match its Golden response".into());
    }
    let hot_search_request = protocol.build_hot_search_request(&profile, 1_796_382_733_456, 128)?;
    for required in [
        "/reading/bookapi/plan/v1/?",
        "from=search_input_page",
        "query_history_removed=false",
        "search_middle_page_version=4",
        "new_search_middle_page=true",
        "hot_word_exchange=false",
    ] {
        if !hot_search_request.url.contains(required) {
            return Err("M3 hot-search request shape mismatch".into());
        }
    }
    if !hot_search_request.signed {
        return Err("M3 hot-search request must use the v1.0.3 signing path".into());
    }

    let new_releases_body = fs::read(directory.join("new_releases_response.json"))?;
    let new_releases_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("new_releases_expected.json"),
    )?)?;
    let (new_releases, next_offset, session) =
        protocol.parse_new_releases_response(200, &new_releases_body)?;
    if serde_json::to_value(new_releases)? != new_releases_expected
        || next_offset != 10
        || session != "release-session"
    {
        return Err("M3 new-releases fixture or paging state mismatch".into());
    }
    let new_releases_request =
        protocol.build_new_releases_request(&profile, "20261204", 0, "", 1_796_382_733_456, 129)?;
    for required in [
        "/reading/user/subscribe/list/v1/?",
        "order_experiment=descend",
        "offset=0",
        "target_date=20261204",
        "active_panel=5",
        "need_calendar_schema=true",
    ] {
        if !new_releases_request.url.contains(required) {
            return Err("M3 new-releases request shape mismatch".into());
        }
    }
    if !new_releases_request.signed {
        return Err("M3 new-releases request must use the v1.0.3 signing path".into());
    }

    let category_front_body = fs::read(directory.join("category_front_response.json"))?;
    let category_front_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("category_front_expected.json"),
    )?)?;
    let category_front = protocol.parse_category_front_response(200, &category_front_body)?;
    if serde_json::to_value(category_front)? != category_front_expected {
        return Err("M3 category-front fixture does not match its Golden response".into());
    }
    let category_front_request =
        protocol.build_category_front_request(&profile, "68", 1_796_382_733_456, 130)?;
    let front_order = ["category_id=68", "count=20", "offset=0", "user_is_login=0"];
    let front_positions = front_order
        .iter()
        .map(|part| category_front_request.url.find(part))
        .collect::<Vec<_>>();
    if !category_front_request.signed
        || !category_front_request
            .url
            .contains("/reading/bookapi/new_category/front/v1/?")
        || front_positions.iter().any(Option::is_none)
        || !front_positions.windows(2).all(|pair| pair[0] < pair[1])
    {
        return Err("M3 category-front request route/order mismatch".into());
    }

    let category_landing_body = fs::read(directory.join("category_landing_response.json"))?;
    let category_landing_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("category_landing_expected.json"),
    )?)?;
    let (category_landing, category_next_offset) =
        protocol.parse_category_landing_response(200, &category_landing_body)?;
    if serde_json::to_value(category_landing)? != category_landing_expected
        || category_next_offset != 20
    {
        return Err("M3 category-landing fixture or next offset mismatch".into());
    }
    let category_filters = BTreeMap::from([
        ("book_status".to_owned(), "0".to_owned()),
        ("sort_by".to_owned(), "76".to_owned()),
        ("sub_category".to_owned(), "515".to_owned()),
        ("word_type".to_owned(), "1".to_owned()),
    ]);
    let category_landing_options = CatalogCategoryLandingRequestOptions {
        tab: "1".to_owned(),
        filters: category_filters.clone(),
        offset: 20,
    };
    let category_landing_request = protocol.build_category_landing_request(
        &profile,
        "68",
        &category_landing_options,
        1_796_382_733_456,
        131,
    )?;
    let landing_order = [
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
    let landing_positions = landing_order
        .iter()
        .map(|part| category_landing_request.url.find(part))
        .collect::<Vec<_>>();
    if !category_landing_request.signed
        || !category_landing_request
            .url
            .contains("/reading/bookapi/new_category/landing/v1/?")
        || landing_positions.iter().any(Option::is_none)
        || !landing_positions.windows(2).all(|pair| pair[0] < pair[1])
    {
        return Err("M3 category-landing request route/order mismatch".into());
    }
    let all_tab_options = CatalogCategoryLandingRequestOptions {
        tab: "8".to_owned(),
        filters: BTreeMap::new(),
        offset: 0,
    };
    let all_tab_request = protocol.build_category_landing_request(
        &profile,
        "68",
        &all_tab_options,
        1_796_382_733_456,
        132,
    )?;
    if all_tab_request.url.contains("query_gender=") {
        return Err("M3 all-category tab must omit query_gender".into());
    }
    let category_cursor = V103CatalogProtocol::encode_category_landing_cursor(
        "68",
        "1",
        &category_filters,
        category_next_offset,
    )?;
    let decoded_category_cursor =
        V103CatalogProtocol::decode_category_landing_cursor(&category_cursor)?;
    if decoded_category_cursor
        != Some(CatalogCategoryLandingCursor {
            category_id: "68".to_owned(),
            tab: "1".to_owned(),
            filters: category_filters.clone(),
            offset: 20,
        })
    {
        return Err("M3 category cursor did not round-trip".into());
    }
    let resolved_category = V103CatalogProtocol::resolve_category_landing_options(
        "68",
        &CatalogCategoryLandingOptions {
            tab: String::new(),
            filters: BTreeMap::new(),
            cursor: category_cursor.clone(),
        },
    )?;
    if resolved_category
        != (CatalogCategoryLandingRequestOptions {
            tab: "1".to_owned(),
            filters: category_filters.clone(),
            offset: 20,
        })
    {
        return Err("M3 category cursor binding did not restore its selection".into());
    }
    if V103CatalogProtocol::resolve_category_landing_options(
        "69",
        &CatalogCategoryLandingOptions {
            cursor: category_cursor.clone(),
            ..CatalogCategoryLandingOptions::default()
        },
    )
    .is_ok()
    {
        return Err("M3 category cursor accepted a mismatched category".into());
    }

    let discover_tab_body = fs::read(directory.join("discover_tab_response.json"))?;
    let discover_tab_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("discover_tab_expected.json"),
    )?)?;
    let discover_channel = protocol.resolve_discover_channel("推荐")?;
    let discover_tab =
        protocol.parse_discover_tab_response(200, &discover_tab_body, &discover_channel)?;
    if serde_json::to_value(&discover_tab)? != discover_tab_expected {
        return Err("M3 discovery tab fixture differs from its Golden response".into());
    }
    let discover_tab_request =
        protocol.build_discover_tab_request(&profile, &discover_channel, 1_796_379_072_345, 133)?;
    let discover_tab_order = [
        "tab_type=-1",
        "offset=0",
        "client_req_type=3",
        "bottom_tab_type=7",
        "bottom_tab_type_list=7%2C0%2C1%2C2%2C3%2C4",
    ];
    let discover_tab_positions = discover_tab_order
        .iter()
        .map(|part| discover_tab_request.url.find(part))
        .collect::<Vec<_>>();
    if !discover_tab_request.signed
        || !discover_tab_request
            .url
            .contains("/reading/bookapi/bookmall/tab/v1/?")
        || discover_tab_positions.iter().any(Option::is_none)
        || !discover_tab_positions
            .windows(2)
            .all(|pair| pair[0] < pair[1])
    {
        return Err("M3 discovery tab request route/order mismatch".into());
    }
    let discover_continuation = discover_tab
        .continuation
        .clone()
        .ok_or("M3 discovery tab continuation missing")?;
    let discover_change_body = fs::read(directory.join("discover_change_response.json"))?;
    let discover_change_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("discover_change_expected.json"),
    )?)?;
    let discover_change =
        protocol.parse_discover_cell_change_response(200, &discover_change_body)?;
    if serde_json::to_value(&discover_change)? != discover_change_expected {
        return Err("M3 discovery cell-change fixture differs from its Golden response".into());
    }
    let discover_cell_request = protocol.build_discover_cell_change_request(
        &profile,
        &discover_continuation,
        1_796_379_072_345,
        134,
    )?;
    let discover_cell_order = [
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
    let discover_cell_positions = discover_cell_order
        .iter()
        .map(|part| discover_cell_request.url.find(part))
        .collect::<Vec<_>>();
    if !discover_cell_request.signed
        || !discover_cell_request
            .url
            .contains("/reading/bookapi/bookmall/cell/change/v1/?")
        || discover_cell_positions.iter().any(Option::is_none)
        || !discover_cell_positions
            .windows(2)
            .all(|pair| pair[0] < pair[1])
    {
        return Err("M3 discovery cell-change request route/order mismatch".into());
    }
    let discover_cursor = V103CatalogProtocol::encode_discover_cursor(
        &discover_channel.name,
        &CatalogDiscoverContinuation {
            offset: discover_change.next_offset,
            ..discover_continuation.clone()
        },
    )?;
    let decoded_discover_cursor = V103CatalogProtocol::decode_discover_cursor(&discover_cursor)?;
    if decoded_discover_cursor
        != Some((
            "推荐".to_owned(),
            CatalogDiscoverContinuation {
                offset: 24,
                ..discover_continuation.clone()
            },
        ))
    {
        return Err("M3 discovery opaque cursor did not round-trip".into());
    }

    let rank_groups_body = fs::read(directory.join("rank_groups_response.json"))?;
    let rank_groups_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("rank_groups_expected.json"),
    )?)?;
    let rank_groups = protocol.parse_rank_groups_response(200, &rank_groups_body)?;
    if serde_json::to_value(rank_groups)? != rank_groups_expected {
        return Err("M3 classic rank-groups fixture does not match its Golden response".into());
    }
    let rank_groups_request =
        protocol.build_rank_groups_request(&profile, 1_796_379_072_345, 135)?;
    let rank_groups_order = [
        "tab_type=11",
        "offset=0",
        "client_req_type=3",
        "bottom_tab_type=0",
        "bottom_tab_type_list=7%2C0%2C1%2C2%2C3%2C4",
    ];
    let rank_groups_positions = rank_groups_order
        .iter()
        .map(|part| rank_groups_request.url.find(part))
        .collect::<Vec<_>>();
    if !rank_groups_request.signed
        || !rank_groups_request
            .url
            .contains("/reading/bookapi/bookmall/tab/v1/?")
        || rank_groups_positions.iter().any(Option::is_none)
        || !rank_groups_positions
            .windows(2)
            .all(|pair| pair[0] < pair[1])
    {
        return Err("M3 classic rank-groups request route/order mismatch".into());
    }

    let rank_rows_body = fs::read(directory.join("rank_rows_response.json"))?;
    let rank_rows_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("rank_rows_expected.json"),
    )?)?;
    let rank_options = CatalogRankRowsOptions {
        cell_id: String::new(),
        offset: 0,
    };
    let rank_rows_request =
        protocol.build_rank_rows_request(&profile, &rank_options, 1_796_379_072_345, 136)?;
    let rank_rows_order = [
        "cell_id=7224069876808155173",
        "show_type=169",
        "offset=0",
        "limit=20",
        "change_type=1",
        "tab_type=11",
        "client_req_type=3",
        "user_is_login=0",
    ];
    let rank_rows_positions = rank_rows_order
        .iter()
        .map(|part| rank_rows_request.url.find(part))
        .collect::<Vec<_>>();
    if !rank_rows_request.signed
        || !rank_rows_request
            .url
            .contains("/reading/bookapi/bookmall/cell/change/v1/?")
        || rank_rows_positions.iter().any(Option::is_none)
        || !rank_rows_positions.windows(2).all(|pair| pair[0] < pair[1])
    {
        return Err("M3 classic rank-rows request route/order mismatch".into());
    }
    let rank_rows = protocol.parse_rank_rows_response(200, &rank_rows_body, 0)?;
    if serde_json::to_value(rank_rows)? != rank_rows_expected {
        return Err("M3 classic rank-rows fixture does not match its Golden response".into());
    }

    let rank_last_body = fs::read(directory.join("rank_rows_last_response.json"))?;
    let rank_last_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("rank_rows_last_expected.json"),
    )?)?;
    let rank_last = protocol.parse_rank_rows_response(200, &rank_last_body, 20)?;
    if serde_json::to_value(rank_last)? != rank_last_expected {
        return Err("M3 classic last rank page differs from its Golden response".into());
    }
    let rank_empty_body = fs::read(directory.join("rank_rows_empty_response.json"))?;
    let rank_empty_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("rank_rows_empty_expected.json"),
    )?)?;
    let rank_empty = protocol.parse_rank_rows_response(200, &rank_empty_body, 0)?;
    if serde_json::to_value(rank_empty)? != rank_empty_expected {
        return Err("M3 empty rank page omitted or included the wrong JSON fields".into());
    }

    let short_rank_work_body = fs::read(directory.join("short_rank_work_response.json"))?;
    let short_rank_work_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("short_rank_work_expected.json"),
    )?)?;
    let short_rank_work = protocol.parse_short_rank_response(200, &short_rank_work_body)?;
    if serde_json::to_value(&short_rank_work)? != short_rank_work_expected {
        return Err("M3 short-rank work fixture differs from its Golden response".into());
    }
    let rank_options = CatalogShortRankOptions {
        content: "human".to_owned(),
        board: "human_hot_play".to_owned(),
        cursor: String::new(),
    };
    let resolved = V103CatalogProtocol::resolve_short_rank_options(&rank_options)?;
    let request = protocol.build_short_rank_request(&profile, &resolved, 1_796_379_072_345)?;
    let request_order = [
        "cell_id=7470092475068071998",
        "tab_type=26",
        "selected_items=human",
        "sub_selected_items=human_hot_play",
        "offset=0",
        "limit=0",
        "client_req_type=2",
        "client_template=2",
        "unlimited_selector_change_type=1",
        "user_is_login=0",
    ];
    let request_positions = request_order
        .iter()
        .map(|part| request.url.find(part))
        .collect::<Vec<_>>();
    if !request.signed
        || !request
            .url
            .contains("/reading/bookapi/bookmall/cell/change/v1/?")
        || request.url.contains("&ts=")
        || request_positions.iter().any(Option::is_none)
        || !request_positions.windows(2).all(|pair| pair[0] < pair[1])
        || !request.url.contains("_rticket=1796379072345")
        || !request.headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("x-ss-req-ticket") && value == "1796379072345"
        })
    {
        return Err("M3 short-rank V5 request contract mismatch".into());
    }
    let page = V103CatalogProtocol::build_short_rank_page(&short_rank_work, &resolved)?;
    if page.content != "human"
        || page.board != "human_hot_play"
        || page.items.len() != 2
        || page.items[0].position != 1
        || page.items[1].position != 2
        || page.cursor.is_empty()
    {
        return Err("M3 short-rank selection or page cursor mismatch".into());
    }
    let decoded = V103CatalogProtocol::decode_short_rank_cursor(&page.cursor)?
        .ok_or("M3 short-rank cursor did not decode")?;
    if decoded.offset != 10
        || decoded.content != "human"
        || decoded.board != "human_hot_play"
        || decoded.seen != vec!["7100000000000101".to_owned(), "7100000000000102".to_owned()]
        || decoded.session != "synthetic-rank-session-a"
    {
        return Err("M3 short-rank cursor lost selection/session/seen state".into());
    }
    let resumed = V103CatalogProtocol::resolve_short_rank_options(&CatalogShortRankOptions {
        cursor: page.cursor.clone(),
        ..CatalogShortRankOptions::default()
    })?;
    let next_request = protocol.build_short_rank_request(&profile, &resumed, 1_796_379_072_345)?;
    if !next_request.url.contains("offset=10")
        || !next_request
            .url
            .contains("unlimited_selector_change_type=2")
        || !next_request
            .url
            .contains("filter_ids=7100000000000101%2C7100000000000102")
        || !next_request
            .url
            .contains("session_id=synthetic-rank-session-a")
        || next_request.url.contains("&ts=")
    {
        return Err("M3 short-rank next-page request mismatch".into());
    }
    if V103CatalogProtocol::resolve_short_rank_options(&CatalogShortRankOptions {
        content: "all".to_owned(),
        cursor: page.cursor.clone(),
        ..CatalogShortRankOptions::default()
    })
    .is_ok()
    {
        return Err("M3 short-rank cursor accepted a mismatched selector".into());
    }

    let actor_body = fs::read(directory.join("short_rank_actor_response.json"))?;
    let actor_expected: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("short_rank_actor_expected.json"),
    )?)?;
    let actor_page = protocol.parse_short_rank_response(200, &actor_body)?;
    if serde_json::to_value(&actor_page)? != actor_expected {
        return Err("M3 short-rank actor fixture differs from its Golden response".into());
    }
    let actor_resolved =
        V103CatalogProtocol::resolve_short_rank_options(&CatalogShortRankOptions {
            content: "ranklist_celebrity".to_owned(),
            ..CatalogShortRankOptions::default()
        })?;
    let actor_request = protocol.build_short_rank_request(
        &profile,
        &CatalogShortRankResolvedOptions {
            offset: 10,
            seen: vec!["7100000000001401".to_owned()],
            session: "actor-session".to_owned(),
            ..actor_resolved
        },
        1_796_379_072_345,
    )?;
    if actor_request.url.contains("filter_ids=")
        || !actor_request
            .url
            .contains("selected_items=ranklist_celebrity")
        || !actor_request.url.contains("session_id=actor-session")
    {
        return Err("M3 actor rank request must omit filter_ids and retain session".into());
    }

    verify_m3_person_filter(directory, &protocol, &profile)?;

    crate::danmaku::verify_m3_danmaku(directory)?;
    println!(
        "M3 verification passed: catalog Golden responses plus bounded Danmaku request, cursor and time-window fixtures."
    );
    Ok(())
}

fn verify_m3_person_filter(
    directory: &Path,
    protocol: &V103CatalogProtocol,
    profile: &DeviceProfile,
) -> Result<(), Box<dyn Error>> {
    let person_id = "7100000000000401";
    let profile_request =
        protocol.build_person_profile_request(profile, person_id, 1_796_379_072_345, 501)?;
    if profile_request.method != "GET"
        || !profile_request.signed
        || !profile_request
            .url
            .contains("/reading/user/profile/get/v1/?")
        || !profile_request.url.contains("user_id=7100000000000401")
        || !profile_request.url.contains("user_is_login=0")
    {
        return Err("M3 person-profile request differs from its bounded route contract".into());
    }

    let profile_response = fs::read(directory.join("person_profile_response.json"))?;
    let expected_profile: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("person_profile_expected.json"),
    )?)?;
    let person = protocol.parse_person_profile_response(200, &profile_response)?;
    if serde_json::to_value(&person)? != expected_profile {
        return Err("M3 public-profile response differs from its Golden fixture".into());
    }
    for (status, body) in [
        (503, profile_response.as_slice()),
        (200, b"not-json".as_slice()),
    ] {
        if protocol.parse_person_profile_response(status, body).is_ok() {
            return Err("M3 public-profile parser accepted an invalid response".into());
        }
    }

    let tabs_request =
        protocol.build_person_works_tabs_request(profile, person_id, 1_796_379_072_345, 502)?;
    if tabs_request.method != "POST"
        || !tabs_request.signed
        || !tabs_request
            .url
            .contains("/novel/commentapi/user/profile/7100000000000401/v1?")
    {
        return Err("M3 person-works-tabs request route differs from contract".into());
    }
    let tabs_body = tabs_request
        .body
        .as_ref()
        .ok_or_else(|| std::io::Error::other("M3 person-works-tabs request body is missing"))?;
    let tabs_input: Value = serde_json::from_slice(tabs_body)?;
    if tabs_input.get("target_user_id").and_then(Value::as_str) != Some(person_id)
        || tabs_input.get("comment_source").and_then(Value::as_i64) != Some(1506)
    {
        return Err("M3 person-works-tabs request body differs from contract".into());
    }
    let tabs_response = fs::read(directory.join("person_works_tabs_response.json"))?;
    let tab = protocol
        .parse_person_works_tabs_response(200, &tabs_response)?
        .ok_or_else(|| std::io::Error::other("synthetic person works tab was not discovered"))?;
    if tab.tab != 10 || tab.sub != 20 {
        return Err("M3 person-works tab selection differs from expected precedence".into());
    }

    let works_request = protocol.build_person_works_request(
        profile,
        person_id,
        "opaque-next-cursor",
        &tab,
        1_796_379_072_345,
        503,
    )?;
    if works_request.method != "POST" || !works_request.signed {
        return Err("M3 person-works request should be a signed POST".into());
    }
    let works_body = works_request
        .body
        .as_ref()
        .ok_or_else(|| std::io::Error::other("M3 person-works request body is missing"))?;
    let works_input: Value = serde_json::from_slice(works_body)?;
    if works_input.get("target_user_id").and_then(Value::as_str) != Some(person_id)
        || works_input.get("cursor").and_then(Value::as_str) != Some("opaque-next-cursor")
        || works_input.get("count").and_then(Value::as_i64) != Some(18)
        || works_input.get("tab_type").and_then(Value::as_i64) != Some(10)
        || works_input.get("sub_tab_type").and_then(Value::as_i64) != Some(20)
    {
        return Err(
            "M3 person-works paging request does not preserve the selected tab/cursor".into(),
        );
    }
    let works_response = fs::read(directory.join("person_works_response.json"))?;
    let expected_works: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("person_works_expected.json"),
    )?)?;
    let works = protocol.parse_person_works_response(200, &works_response)?;
    if serde_json::to_value(&works)? != expected_works
        || works.next_cursor != "next-page-1"
        || !works.has_more
    {
        return Err("M3 person-works response differs from its Golden fixture".into());
    }
    let page = V103CatalogProtocol::build_person_works_page(&works, person_id, None, &tab)?;
    let decoded_person_cursor = V103CatalogProtocol::decode_person_works_cursor(&page.cursor)?
        .ok_or_else(|| std::io::Error::other("person works continuation cursor was not encoded"))?;
    if decoded_person_cursor.user_id != person_id
        || decoded_person_cursor.tab != tab
        || decoded_person_cursor.next_cursor != "next-page-1"
    {
        return Err("M3 person-works cursor lost its user/tab binding".into());
    }
    let wrong_user_cursor = crate::catalog::CatalogPersonWorksCursor {
        user_id: "7100000000000999".to_owned(),
        ..decoded_person_cursor.clone()
    };
    if V103CatalogProtocol::build_person_works_page(
        &works,
        person_id,
        Some(&wrong_user_cursor),
        &tab,
    )
    .is_ok()
    {
        return Err("M3 person-works accepted a cursor belonging to another user".into());
    }
    if V103CatalogProtocol::decode_person_works_cursor("pw1.not-base64!").is_ok() {
        return Err("M3 person-works accepted a malformed continuation token".into());
    }

    let panel_response = fs::read(directory.join("short_filter_panel_response.json"))?;
    let expected_panel: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("short_filter_panel_expected.json"),
    )?)?;
    let panel = protocol.parse_short_filter_response(200, &panel_response)?;
    if serde_json::to_value(&panel)? != expected_panel {
        return Err("M3 short-filter selector panel differs from Golden fixture".into());
    }
    let mut distribution_protocol = protocol.clone();
    distribution_protocol.distribution_origin = "https://filter.example.invalid".to_owned();
    let panel_request = distribution_protocol.build_short_filter_panel_request(
        profile,
        "comic_series",
        1_796_379_072_345,
        504,
    )?;
    if panel_request.method != "POST"
        || !panel_request.signed
        || !panel_request.url.starts_with(
            "https://filter.example.invalid/reading/distribution/category/landpage/v1/?",
        )
    {
        return Err(
            "M3 short-filter selector request did not use its independent distribution origin"
                .into(),
        );
    }
    let panel_body = panel_request
        .body
        .as_ref()
        .ok_or_else(|| std::io::Error::other("M3 short-filter panel body is missing"))?;
    let panel_input: Value = serde_json::from_slice(panel_body)?;
    if panel_input.get("req_type").and_then(Value::as_str) != Some("only_panel")
        || panel_input.get("req_scene").and_then(Value::as_str) != Some("comic_series")
    {
        return Err("M3 short-filter panel request body differs from contract".into());
    }

    let mut selections = BTreeMap::new();
    selections.insert("genre".to_owned(), vec!["comic_series".to_owned()]);
    selections.insert("online_time".to_owned(), vec!["recent".to_owned()]);
    let options = crate::catalog::CatalogShortFilterOptions {
        selections: selections.clone(),
        cursor: String::new(),
    };
    let resolved = V103CatalogProtocol::resolve_short_filter_options(&options)?;
    let content_request = distribution_protocol.build_short_filter_request(
        profile,
        &resolved,
        1_796_379_072_345,
        505,
    )?;
    if !content_request
        .url
        .starts_with("https://filter.example.invalid/reading/distribution/category/landpage/v1/?")
    {
        return Err("M3 short-filter content route did not use distribution origin".into());
    }
    let content_body = content_request
        .body
        .as_ref()
        .ok_or_else(|| std::io::Error::other("M3 short-filter content body is missing"))?;
    let content_input: Value = serde_json::from_slice(content_body)?;
    let selected = content_input
        .get("select_items")
        .and_then(Value::as_object)
        .ok_or_else(|| std::io::Error::other("M3 short-filter select_items is not an object"))?;
    if content_input.get("req_type").and_then(Value::as_str) != Some("only_content")
        || content_input.get("req_scene").and_then(Value::as_str) != Some("comic_series")
        || content_input.get("offset").and_then(Value::as_u64) != Some(0)
        || content_input.get("limit").and_then(Value::as_u64) != Some(18)
        || selected.len() != 8
        || selected
            .get("online_time")
            .and_then(Value::as_array)
            .and_then(|v| v.first())
            .and_then(Value::as_str)
            != Some("recent")
    {
        return Err("M3 short-filter request lost its selections, scene or page limit".into());
    }

    let content_response = fs::read(directory.join("short_filter_response.json"))?;
    let expected_content: Value = serde_json::from_str(&fs::read_to_string(
        directory.join("short_filter_expected.json"),
    )?)?;
    let content = protocol.parse_short_filter_response(200, &content_response)?;
    if serde_json::to_value(&content)? != expected_content
        || content.next_offset != 18
        || content.session_id != "filter-session-1"
        || !content.has_more
    {
        return Err("M3 short-filter content response differs from Golden fixture".into());
    }
    let page = V103CatalogProtocol::build_short_filter_page(&content, &resolved)?;
    let decoded_filter_cursor = V103CatalogProtocol::decode_short_filter_cursor(&page.cursor)?
        .ok_or_else(|| std::io::Error::other("short-filter cursor was not encoded"))?;
    if decoded_filter_cursor.offset != 18
        || decoded_filter_cursor.session != "filter-session-1"
        || decoded_filter_cursor.seen != vec!["7100000000000403".to_owned()]
        || decoded_filter_cursor.selections != selections
    {
        return Err("M3 short-filter cursor lost paging/session/selection state".into());
    }
    let mut mismatched_options = options;
    mismatched_options.cursor = page.cursor.clone();
    mismatched_options
        .selections
        .insert("genre".to_owned(), vec!["ai_series".to_owned()]);
    if V103CatalogProtocol::resolve_short_filter_options(&mismatched_options).is_ok() {
        return Err("M3 short-filter accepted a cursor bound to other selections".into());
    }
    if protocol.parse_short_filter_response(503, b"{}").is_ok()
        || V103CatalogProtocol::decode_short_filter_cursor("sf1.bad!").is_ok()
    {
        return Err("M3 short-filter accepted an invalid status or cursor".into());
    }
    Ok(())
}

#[cfg(test)]
mod m3_tests {
    use super::verify_m3;
    use std::path::PathBuf;

    #[test]
    fn verifies_checked_in_m3_search_fixtures() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m3");
        let result = verify_m3(&directory);
        assert!(result.is_ok(), "M3 fixture verification failed: {result:?}");
    }
}

fn verify_m3_series_detail(
    directory: &Path,
    protocol: &V103CatalogProtocol,
    profile: &DeviceProfile,
) -> Result<(), Box<dyn Error>> {
    let response = fs::read(directory.join("series_detail_response.json"))?;
    let expected: Value =
        serde_json::from_slice(&fs::read(directory.join("series_detail_expected.json"))?)?;
    let actual = protocol.parse_series_detail_response(200, &response)?;
    if serde_json::to_value(actual)? != expected {
        return Err(
            "M3 series-detail fixture does not match its Go-compatible Golden response".into(),
        );
    }

    let request =
        protocol.build_series_detail_request(profile, "7100000000000101", 1_796_382_733_456)?;
    let request_body = request
        .body
        .as_deref()
        .ok_or("M3 series-detail request body is missing")?;
    let request_json: Value = serde_json::from_slice(request_body)?;
    if request.method != "POST"
        || !request.url.contains("/novel/player/video_detail/v1/?")
        || !request.url.contains("_rticket=1796382733456")
        || request.url.contains("ts=")
        || !request.url.contains("version_code=74332")
        || request_json["series_id"] != "7100000000000101"
        || request_json["biz_param"]["caller_scene"] != "single_col"
        || request_json["biz_param"]["source"] != 4
        || !request.signed
        || !request
            .headers
            .iter()
            .any(|(name, value)| name.eq_ignore_ascii_case("x-ss-stub") && value.len() == 32)
    {
        return Err("M3 series-detail V5 request route, body or header mismatch".into());
    }

    let unknown_response =
        fs::read(directory.join("series_detail_unknown_playability_response.json"))?;
    let unknown = protocol.parse_series_detail_response(200, &unknown_response)?;
    if unknown.episodes.len() != 1
        || unknown.episodes[0].playable
        || unknown.episodes[0].playability_known
    {
        return Err("M3 omitted disable_play was not kept as unknown playability".into());
    }
    Ok(())
}
fn verify_m3_series_batch(
    directory: &Path,
    protocol: &V103CatalogProtocol,
    profile: &DeviceProfile,
) -> Result<(), Box<dyn Error>> {
    let body = fs::read(directory.join("series_batch_response.json"))?;
    let rows = protocol.parse_series_batch_response(200, &body)?;
    if rows.len() != 2
        || rows
            .get("7100000000000201")
            .map(|detail| detail.item.title.as_str())
            != Some("Batch Lantern")
        || rows
            .get("7100000000000202")
            .map(|detail| detail.item.title.as_str())
            != Some("Batch Harbor")
    {
        return Err("M3 series-batch fixture rows or identities mismatch".into());
    }

    let inputs = vec![
        " 7100000000000202 ".to_owned(),
        "7100000000000201".to_owned(),
        "7100000000000202".to_owned(),
    ];
    let plan = protocol.resolve_series_batch_plan(&inputs, 0)?;
    if plan.ids != vec!["7100000000000202".to_owned(), "7100000000000201".to_owned()]
        || plan.chunks.len() != 1
        || plan.request_budget != 10
    {
        return Err("M3 series-batch deduplication, order or budget mismatch".into());
    }
    let ordered = plan.ordered_results(&rows)?;
    if ordered.len() != 2 || ordered[0].item.id != "7100000000000202" {
        return Err("M3 series-batch sparse result ordering mismatch".into());
    }

    let request =
        protocol.build_series_batch_request(profile, &plan.chunks[0], 1_796_382_733_456)?;
    let request_body = request
        .body
        .as_deref()
        .ok_or("M3 series-batch request body is missing")?;
    let request_json: Value = serde_json::from_slice(request_body)?;
    if request.method != "POST"
        || !request
            .url
            .contains("/novel/player/multi_video_detail/player/v1?")
        || !request.url.contains("_rticket=1796382733456")
        || request.url.contains("ts=")
        || !request.url.contains("version_code=74332")
        || request_json["series_id"] != "7100000000000202,7100000000000201"
        || request_json["dr_scene"] != "player"
        || request_json["biz_param"]["source"] != 7
        || request_json["biz_param"]["use_os_player"] != false
        || !request.signed
        || !request
            .headers
            .iter()
            .any(|(name, value)| name.eq_ignore_ascii_case("x-ss-stub") && value.len() == 32)
    {
        return Err("M3 series-batch V5 request contract mismatch".into());
    }
    Ok(())
}
