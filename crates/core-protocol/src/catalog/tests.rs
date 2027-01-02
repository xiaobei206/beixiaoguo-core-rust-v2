#[cfg(test)]
mod tests {
    use super::{
        CatalogAlbum, V103CatalogProtocol, HOT_AGGREGATE_LIMIT, HOT_BOARD_LIMIT, HOT_ROW_LIMIT,
        HOT_TOPIC_LIMIT,
    };
    use crate::transport::{
        CancellationToken, HttpClient, HttpResponse, RedirectPolicy, RequestBudget, RoundTripper,
        TransportLimits, parse_absolute_url,
    };
    use core_model::{CatalogSearchOptions, CoreError, DeviceProfile, ErrorCode};
    use serde_json::json;

    fn fixture_device_profile() -> Result<DeviceProfile, serde_json::Error> {
        serde_json::from_str(include_str!(
            "../../../../fixtures/m3/registered_device_profile.json"
        ))
    }
    use std::sync::Arc;
    use std::time::Instant;

    #[test]
    fn person_profile_preserves_multiline_description() -> Result<(), Box<dyn std::error::Error>> {
        let body = json!({
            "code": 0,
            "data": {
                "ugc_user": {
                    "user_id": "7100000000000101",
                    "base_info": {
                        "user_name": "Actor",
                        "description": "first line\nsecond line\tcontinued",
                        "user_avatar": "https://avatar.invalid/actor.png"
                    }
                }
            }
        });
        let parsed = V103CatalogProtocol::default()
            .parse_person_profile_response(200, &serde_json::to_vec(&body)?)?;
        assert_eq!(parsed.description, "first line\nsecond line\tcontinued");
        assert!(!super::has_disallowed_control_chars(&parsed.description));
        assert!(super::has_disallowed_control_chars("bad\u{1}text"));
        Ok(())
    }

    #[test]
    fn catalog_text_parsers_preserve_multiline_descriptions()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();

        let mut series: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/series_detail_response.json"
        ))?;
        series["data"]["video_data"]["series_intro"] = json!("series line one\nseries line two");
        let detail = protocol.parse_series_detail_response(200, &serde_json::to_vec(&series)?)?;
        assert_eq!(
            detail.item.description,
            "series line one\nseries line two"
        );

        let mut person_works: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/person_works_response.json"
        ))?;
        person_works["data"]["data_list"][0]["video"]["common"]["intro"] =
            json!("works line one\nworks line two");
        let works = protocol
            .parse_person_works_response(200, &serde_json::to_vec(&person_works)?)?;
        assert_eq!(
            works.items[0].description,
            "works line one\nworks line two"
        );

        let mut releases: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/new_releases_response.json"
        ))?;
        releases["data"]["subscribe_items"][0]["subscribe_data"]["video_desc"] =
            json!("release line one\nrelease line two");
        releases["data"]["subscribe_items"][1]["item_desc"] =
            json!("upcoming line one\nupcoming line two");
        releases["data"]["subscribe_items"][1]["sub_info"] =
            json!("note line one\nnote line two");
        let (release_page, _, _) =
            protocol.parse_new_releases_response(200, &serde_json::to_vec(&releases)?)?;
        assert_eq!(
            release_page.items[0].description,
            "release line one\nrelease line two"
        );
        assert_eq!(
            release_page.items[1].description,
            "upcoming line one\nupcoming line two"
        );
        assert_eq!(release_page.items[1].note, "note line one\nnote line two");

        let mut short_rank: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/short_rank_actor_response.json"
        ))?;
        short_rank["data"]["cell_view"]["cell_data"][0]["ugc_user_data"][0]["intro"] =
            json!("actor line one\nactor line two");
        let rank = protocol.parse_short_rank_response(200, &serde_json::to_vec(&short_rank)?)?;
        assert_eq!(rank.items[0].intro, "actor line one\nactor line two");

        Ok(())
    }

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
                    include_bytes!("../../../../fixtures/m3/catalog_album_response.json").to_vec()
                }
                "/reading/bookapi/search/tab/v" => {
                    include_bytes!("../../../../fixtures/m3/catalog_search_response.json").to_vec()
                }
                "/reading/bookapi/search/suggest/v1/" => {
                    include_bytes!("../../../../fixtures/m3/search_suggestions_response.json").to_vec()
                }
                "/reading/bookapi/search/cue/v1/" => {
                    include_bytes!("../../../../fixtures/m3/search_cues_response.json").to_vec()
                }
                "/reading/bookapi/plan/v1/" if request.url.contains("from=search_input_page") => {
                    include_bytes!("../../../../fixtures/m3/hot_search_response.json").to_vec()
                }
                "/reading/bookapi/plan/v1/"
                    if request.url.contains("from=select_panel_recommend") =>
                {
                    include_bytes!("../../../../fixtures/m3/series_recommendations_response.json")
                        .to_vec()
                }
                "/reading/bookapi/plan/v1/" => {
                    include_bytes!("../../../../fixtures/m3/series_seasons_response.json").to_vec()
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
            include_bytes!("../../../../fixtures/m3/catalog_album_response.json"),
            "7100000000000801",
        )?;
        let expected: CatalogAlbum = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/catalog_album_expected.json"
        ))?;
        assert_eq!(parsed, expected);

        let envelope: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/catalog_album_response.json"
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
            include_bytes!("../../../../fixtures/m3/catalog_album_fallback_response.json"),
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
    fn hot_search_skips_unrelated_lynx_object_and_keeps_later_board()
    -> Result<(), Box<dyn std::error::Error>> {
        let payload = json!({
            "code": "0",
            "data": [
                {
                    "lynx_data": r#"{"card_type":"search_banner","enable":true}"#
                },
                {
                    "lynx_data": r#"[{"cell_name":"boards","cell_data":[{"cell_name":"Synthetic Hot Board","video_data":[{"series_id":123,"series_id_str":"7654321098765432109","title":"Synthetic Hot Work"}]}]}]"#
                }
            ]
        });
        let body = serde_json::to_vec(&payload)?;
        let result = V103CatalogProtocol::default().parse_hot_search_response(200, &body)?;
        assert_eq!(result.boards.len(), 1);
        assert_eq!(result.boards[0].items.len(), 1);
        assert_eq!(result.boards[0].items[0].series_id, "7654321098765432109");
        Ok(())
    }

    #[test]
    fn hot_search_accepts_single_cell_object_and_nested_cell_arrays()
    -> Result<(), Box<dyn std::error::Error>> {
        let payload = json!({
            "code": "0",
            "data": [
                {
                    "lynx_data": r#"{"cell_name":"direct","cell_data":[{"cell_name":"Direct Board","video_data":[{"series_id_str":"7100000000001001","title":"Direct Work"}]}]}"#
                },
                {
                    "lynx_data": r#"{"cells":[{"cell_name":"nested","cell_data":[{"cell_name":"Nested Board","video_data":[{"series_id_str":"7100000000001002","title":"Nested Work"}]}]}]}"#
                }
            ]
        });
        let body = serde_json::to_vec(&payload)?;
        let result = V103CatalogProtocol::default().parse_hot_search_response(200, &body)?;
        assert_eq!(result.boards.len(), 2);
        assert_eq!(result.boards[0].items[0].series_id, "7100000000001001");
        assert_eq!(result.boards[1].items[0].series_id, "7100000000001002");
        Ok(())
    }

    #[test]
    fn hot_search_skips_empty_and_null_lynx_payloads()
    -> Result<(), Box<dyn std::error::Error>> {
        let payload = json!({
            "code": "0",
            "data": [
                {"lynx_data": ""},
                {"lynx_data": "   "},
                {"lynx_data": "null"},
                {"lynx_data": null},
                {
                    "lynx_data": r#"[{"cell_name":"boards","cell_data":[{"cell_name":"Synthetic Board","video_data":[{"series_id_str":"7100000000001003","title":"Synthetic Work"}]}]}]"#
                }
            ]
        });
        let body = serde_json::to_vec(&payload)?;
        let result = V103CatalogProtocol::default().parse_hot_search_response(200, &body)?;
        assert_eq!(result.boards.len(), 1);
        assert_eq!(result.boards[0].items[0].series_id, "7100000000001003");
        Ok(())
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

        let body = include_bytes!("../../../../fixtures/m3/series_seasons_response.json");
        let parsed = protocol.parse_series_seasons_response(200, body)?;
        let expected: Vec<super::CatalogAlbumSeason> = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/series_seasons_expected.json"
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
            include_bytes!("../../../../fixtures/m3/series_recommendations_response.json"),
        )?;
        let expected: super::CatalogSeriesRecommendations = serde_json::from_slice(
            include_bytes!("../../../../fixtures/m3/series_recommendations_expected.json"),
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
            "data":(0..6)
                .map(|_| serde_json::json!({"show_type":401,"video_data":vec![row.clone();100]}))
                .collect::<Vec<_>>()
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
        let too_many_rows = (0..=HOT_ROW_LIMIT)
            .map(|index| serde_json::json!({"series_id":index+1,"title":"Work"}))
            .collect::<Vec<_>>();
        let too_many_boards = (0..=HOT_BOARD_LIMIT)
            .map(|_| serde_json::json!({"video_data":[]}))
            .collect::<Vec<_>>();
        let too_many_topics = (0..=HOT_TOPIC_LIMIT)
            .map(|index| serde_json::json!({"topic_id":index+1,"title":"Topic"}))
            .collect::<Vec<_>>();
        let too_many_secondary = (0..=HOT_TOPIC_LIMIT)
            .map(|index| serde_json::json!({"content":format!("heat-{index}")}))
            .collect::<Vec<_>>();
        let cases = [
            serde_json::json!([{"video_data":too_many_rows}]),
            serde_json::json!([{"cell_data":too_many_boards}]),
            serde_json::json!([{"cell_data":[{"video_topic":too_many_topics}]}]),
            serde_json::json!([{"cell_data":[{"video_topic":[{
                "topic_id":"1","title":"Topic","secondary_info_list":too_many_secondary
            }]}]}]),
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
        let cells = (0..(HOT_AGGREGATE_LIMIT / HOT_ROW_LIMIT))
            .map(|_| {
                let rows = (0..HOT_ROW_LIMIT)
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
        assert_eq!(parsed.guesses.len(), HOT_ROW_LIMIT);
        Ok(())
    }

    #[test]
    fn hot_search_rejects_aggregate_row_overflow() -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol::default();
        let make_outer = |count: usize| -> Result<serde_json::Value, Box<dyn std::error::Error>> {
            let cells = (0..count)
                .map(|_| {
                    let rows = (0..HOT_ROW_LIMIT)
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
            "data":[make_outer(21)?,make_outer(1)?]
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
    fn search_preserves_ugc_album_container_instead_of_flattening_preview()
    -> Result<(), Box<dyn std::error::Error>> {
        let body = json!({
            "code": "0",
            "search_tabs": [{ "tab_type": 11, "has_more": false, "data": [{
                "video_data": [{
                    "series_id": "900000000000000001",
                    "title": "测试用户上传合集",
                    "content_type": 1003,
                    "cover": "https://cover.invalid/ugc-album.heic",
                    "album_info": {
                        "album_id_str": "900000000000000001",
                        "album_title": "测试用户上传合集",
                        "episode_cnt": 109,
                        "album_cover": "https://cover.invalid/ugc-album.heic",
                        "video_detail_list": [{
                            "series_id_str": "900000000000000002",
                            "series_title": "测试用户上传合集",
                            "series_cover": "https://cover.invalid/ugc-episode-1.heic",
                            "content_type": 1001,
                            "video_list": [{"vid_index": 1}]
                        }]
                    }
                }]
            }]}]
        });
        let parsed = V103CatalogProtocol::default()
            .parse_search_response(200, &serde_json::to_vec(&body)?)?;
        let items = parsed.items.ok_or("expected parsed search rows")?;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "900000000000000001");
        assert!(items[0].is_album);
        assert_eq!(items[0].title, "测试用户上传合集");
        assert_eq!(items[0].episode_count, 109);
        assert_eq!(items[0].cover_url, "https://cover.invalid/ugc-album.heic");
        Ok(())
    }

    #[test]
    fn album_detail_parses_all_ugc_video_detail_rows_and_indices()
    -> Result<(), Box<dyn std::error::Error>> {
        let body = json!({ "code": 0, "data": { "album_data": {
            "album_id_str": "900000000000000001",
            "title": "测试用户上传合集",
            "cover": "https://cover.invalid/ugc-album.heic",
            "intro": "真实 album_detail 字段别名",
            "episode_cnt": 3,
            "video_detail_list": [
                {"series_id_str":"900000000000000002","series_title":"测试合集","series_cover":"https://cover.invalid/ep1.jpg","video_list":[{"vid":"900000000000000002","vid_index":1,"duration":45,"disable_play":false}]},
                {"series_id_str":"900000000000000003","series_title":"测试合集","series_cover":"https://cover.invalid/ep2.jpg","video_list":[{"vid":"900000000000000003","vid_index":2,"duration":48,"disable_play":false}]},
                {"series_id_str":"900000000000000004","series_title":"测试合集","series_cover":"https://cover.invalid/ep3.jpg","video_list":[{"vid":"900000000000000004","vid_index":3,"duration":51,"disable_play":false}]}
            ]
        }}});
        let album = V103CatalogProtocol::default()
            .parse_album_response(200, &serde_json::to_vec(&body)?, "900000000000000001")?;
        assert!(album.is_episode_collection);
        assert_eq!(album.title, "测试用户上传合集");
        assert_eq!(album.cover_url, "https://cover.invalid/ugc-album.heic");
        assert_eq!(album.description, "真实 album_detail 字段别名");
        assert_eq!(album.season_count, 3);
        assert_eq!(album.seasons.len(), 3);
        assert_eq!(album.seasons[0].series_id, "900000000000000002");
        assert_eq!(album.seasons[0].index, 1);
        assert_eq!(album.seasons[1].series_id, "900000000000000003");
        assert_eq!(album.seasons[1].index, 2);
        assert_eq!(album.seasons[2].series_id, "900000000000000004");
        assert_eq!(album.seasons[2].index, 3);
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
        let body = include_bytes!("../../../../fixtures/m3/new_releases_response.json");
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
            "../../../../fixtures/m3/new_releases_expected.json"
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

fn discover_video_detail<'a>(
    value: Option<&'a Value>,
) -> Result<Option<std::borrow::Cow<'a, Value>>, CoreError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value @ Value::Object(_)) => Ok(Some(std::borrow::Cow::Borrowed(value))),
        Some(Value::String(raw)) if raw.trim().is_empty() => Ok(None),
        Some(Value::String(raw)) => {
            let parsed: Value =
                serde_json::from_str(raw).map_err(|_| protocol("catalog.discover.video_detail"))?;
            match parsed {
                Value::Null => Ok(None),
                value @ Value::Object(_) => Ok(Some(std::borrow::Cow::Owned(value))),
                _ => Err(protocol("catalog.discover.video_detail")),
            }
        }
        _ => Err(protocol("catalog.discover.video_detail")),
    }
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
                    let detail_value = discover_video_detail(video.get("video_detail"))?;
                    if let Some(detail) = detail_value.as_deref().and_then(Value::as_object) {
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
        if let Some(detail_value) = discover_video_detail(cell.get("video_detail"))? {
            if let Some(detail) = detail_value.as_ref().as_object() {
                let entries = discover_array_objects(
                    detail.get("video_detail_list"),
                    "catalog.discover.cell_cards",
                )?;
                discover_add_aggregate(
                    aggregate,
                    entries.len(),
                    "catalog.discover.aggregate_cell_cards",
                )?;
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
        if let Some(detail_value) = discover_video_detail(cell.get("video_detail"))? {
            let detail = detail_value
                .as_ref()
                .as_object()
                .ok_or_else(|| protocol("catalog.discover.cell_video_detail"))?;
            for card in discover_array_objects(
                detail.get("video_detail_list"),
                "catalog.discover.cell_cards",
            )? {
                append_discover_card(card, output)?;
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
    let detail_value = discover_video_detail(object.get("video_detail"))?;
    let detail = detail_value.as_deref().and_then(Value::as_object);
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
            is_album: false,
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
        is_album: false,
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
        is_album: false,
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
            include_bytes!("../../../../fixtures/m3/category_front_response.json"),
        )?;
        let front_expected: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/category_front_expected.json"
        ))?;
        assert_eq!(serde_json::to_value(front)?, front_expected);

        let (landing, offset) = protocol.parse_category_landing_response(
            200,
            include_bytes!("../../../../fixtures/m3/category_landing_response.json"),
        )?;
        let landing_expected: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/category_landing_expected.json"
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
            || item.intro.len() > SHORT_RANK_INTRO_LIMIT
            || has_disallowed_control_chars(&item.intro)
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
            include_bytes!("../../../../fixtures/m3/discover_tab_response.json"),
            &channel,
        )?;
        let expected_tab: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/discover_tab_expected.json"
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
            include_bytes!("../../../../fixtures/m3/discover_change_response.json"),
        )?;
        let expected_change: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/discover_change_expected.json"
        ))?;
        assert_eq!(serde_json::to_value(&change)?, expected_change);
        assert_eq!(change.items.len(), 2);
        assert_eq!(change.items[1].id, "7100000000000813");
        assert_eq!(change.items[1].episode_count, 3);
        assert_eq!(change.next_offset, 24);
        assert_eq!(change.session_id, "discovery-session-b");

        let last = protocol.parse_discover_cell_change_response(
            200,
            include_bytes!("../../../../fixtures/m3/discover_last_response.json"),
        )?;
        let expected_last: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/discover_last_expected.json"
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
            "../../../../fixtures/m3/short_rank_work_response.json"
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
    #[test]
    fn short_rank_accepts_twenty_actors_with_two_subtitles_each()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut body: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/short_rank_actor_response.json"
        ))?;
        let actor = body
            .pointer("/data/cell_view/cell_data/0/ugc_user_data/0")
            .cloned()
            .ok_or_else(|| std::io::Error::other("actor fixture is missing"))?;
        let mut actors = Vec::with_capacity(20);
        for index in 0..20 {
            let mut item = actor.clone();
            item["user_info"]["base_info"]["actor_id_str"] =
                json!(format!("71000000000014{index:02}"));
            item["user_info"]["base_info"]["user_id"] =
                json!(format!("71000000000013{index:02}"));
            item["user_info"]["base_info"]["user_name"] =
                json!(format!("Synthetic Actor {index}"));
            actors.push(item);
        }
        body["data"]["cell_view"]["cell_data"][0]["ugc_user_data"] =
            serde_json::Value::Array(actors);

        let response = V103CatalogProtocol::default()
            .parse_short_rank_response(200, &serde_json::to_vec(&body)?)?;
        assert_eq!(response.items.len(), 20);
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
            include_bytes!("../../../../fixtures/m3/rank_groups_response.json"),
        )?;
        let expected_groups: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/rank_groups_expected.json"
        ))?;
        assert_eq!(serde_json::to_value(&groups)?, expected_groups);
        assert_eq!(groups.len(), 2);

        let page = protocol.parse_rank_rows_response(
            200,
            include_bytes!("../../../../fixtures/m3/rank_rows_response.json"),
            0,
        )?;
        let expected_page: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/rank_rows_expected.json"
        ))?;
        assert_eq!(serde_json::to_value(&page)?, expected_page);
        assert_eq!(page.items[0].rank, 1);
        assert_eq!(page.items[1].rank, 2);
        assert_eq!(page.next_offset, 20);

        let last = protocol.parse_rank_rows_response(
            200,
            include_bytes!("../../../../fixtures/m3/rank_rows_last_response.json"),
            20,
        )?;
        let expected_last: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/rank_rows_last_expected.json"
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
            include_bytes!("../../../../fixtures/m3/rank_rows_empty_response.json"),
            0,
        )?;
        let expected_empty: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/rank_rows_empty_expected.json"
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
const PERSON_REQUEST_COUNT: usize = 18;
const PERSON_ITEMS_LIMIT: usize = 100;
const PERSON_SUBTABS_LIMIT: usize = 100;
const PERSON_NEXT_CURSOR_LIMIT: usize = 1024;
const PERSON_CURSOR_LIMIT: usize = 4096;

const SHORT_FILTER_PATH: &str = "/reading/distribution/category/landpage/v1/";
const SHORT_FILTER_CURSOR_LIMIT: usize = 16 * 1024;
const SHORT_FILTER_OFFSET_LIMIT: usize = 100_000;
const SHORT_FILTER_SEEN_LIMIT: usize = 300;
const SHORT_FILTER_REQUEST_LIMIT: usize = 18;
const SHORT_FILTER_ITEM_LIMIT: usize = 100;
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


#[cfg(test)]
mod audit_pagination_regressions {
    use super::{
        CatalogShortFilterOptions, CatalogShortFilterResolvedOptions, CatalogShortFilterResult,
        CatalogShortRankItem, CatalogShortRankResolvedOptions, CatalogShortRankResponse,
        V103CatalogProtocol,
    };
    use core_model::CatalogItem;
    use std::collections::BTreeMap;

    fn seen_ids(end: usize) -> Vec<String> {
        (1..=end)
            .map(|id| format!("7100000000000{id:04}"))
            .collect()
    }

    #[test]
    fn short_filter_keeps_paginating_after_seen_window_exceeds_300()
    -> Result<(), Box<dyn std::error::Error>> {
        let resolved = CatalogShortFilterResolvedOptions {
            selections: BTreeMap::new(),
            offset: 280,
            seen: seen_ids(290),
            session: "session-01".to_owned(),
        };
        let result = CatalogShortFilterResult {
            items: (291..=308)
                .map(|id| CatalogItem {
                    id: format!("7100000000000{id:04}"),
                    title: format!("series-{id}"),
                    ..CatalogItem::default()
                })
                .collect(),
            next_offset: 298,
            has_more: true,
            session_id: "session-01".to_owned(),
            ..CatalogShortFilterResult::default()
        };

        let page = V103CatalogProtocol::build_short_filter_page(&result, &resolved)?;
        assert!(page.has_more);
        let cursor = V103CatalogProtocol::decode_short_filter_cursor(&page.cursor)?
            .ok_or("short-filter cursor missing")?;
        assert_eq!(cursor.seen.len(), 300);
        let expected_seen = seen_ids(308);
        assert_eq!(cursor.seen.first(), Some(&expected_seen[8]));
        assert_eq!(cursor.seen.last(), expected_seen.last());

        let resumed = V103CatalogProtocol::resolve_short_filter_options(
            &CatalogShortFilterOptions {
                cursor: page.cursor,
                ..CatalogShortFilterOptions::default()
            },
        )?;
        assert_eq!(resumed.seen.len(), 300);
        assert_eq!(resumed.offset, 298);
        assert_eq!(resumed.session, "session-01");
        Ok(())
    }

    #[test]
    fn short_rank_keeps_paginating_after_seen_window_exceeds_300()
    -> Result<(), Box<dyn std::error::Error>> {
        let resolved = CatalogShortRankResolvedOptions {
            content: "all".to_owned(),
            board: String::new(),
            offset: 100,
            seen: seen_ids(290),
            session: "session-01".to_owned(),
        };
        let response = CatalogShortRankResponse {
            items: (291..=308)
                .enumerate()
                .map(|(index, id)| CatalogShortRankItem {
                    position: index + 1,
                    series_id: format!("7100000000000{id:04}"),
                    title: format!("series-{id}"),
                    ..CatalogShortRankItem::default()
                })
                .collect(),
            next_offset: 120,
            has_more: true,
            session_id: "session-01".to_owned(),
            ..CatalogShortRankResponse::default()
        };

        let page = V103CatalogProtocol::build_short_rank_page(&response, &resolved)?;
        assert!(page.has_more);
        let cursor = V103CatalogProtocol::decode_short_rank_cursor(&page.cursor)?
            .ok_or("short-rank cursor missing")?;
        assert_eq!(cursor.seen.len(), 300);
        let expected_seen = seen_ids(308);
        assert_eq!(cursor.seen.first(), Some(&expected_seen[8]));
        assert_eq!(cursor.seen.last(), expected_seen.last());

        let resumed = V103CatalogProtocol::resolve_short_rank_options(
            &super::CatalogShortRankOptions {
                cursor: page.cursor,
                ..super::CatalogShortRankOptions::default()
            },
        )?;
        assert_eq!(resumed.seen.len(), 300);
        assert_eq!(resumed.offset, 120);
        assert_eq!(resumed.session, "session-01");
        Ok(())
    }

    #[test]
    fn series_seasons_ignores_cells_without_show_type() -> Result<(), Box<dyn std::error::Error>> {
        let response = br#"{"code":0,"data":[{},{"cell_data":[{"not_a_season":true}]}]}"#;
        let seasons =
            V103CatalogProtocol::default().parse_series_seasons_response(200, response)?;
        assert!(seasons.is_empty());
        Ok(())
    }
}


#[cfg(test)]
mod reported_p2_regressions {
    use super::{
        CatalogShortRankItem, CatalogShortRankResolvedOptions, CatalogShortRankResponse,
        V103CatalogProtocol,
    };
    use serde_json::{Value, json};

    #[test]
    fn short_rank_positions_advance_after_the_sliding_seen_window() 
    -> Result<(), Box<dyn std::error::Error>> {
        let resolved = CatalogShortRankResolvedOptions {
            content: "all".to_owned(),
            board: String::new(),
            offset: 320,
            seen: (1..=300)
                .map(|id| format!("7100000000000{id:04}"))
                .collect(),
            session: "session-01".to_owned(),
        };
        let response = CatalogShortRankResponse {
            items: (301..=303)
                .enumerate()
                .map(|(index, id)| CatalogShortRankItem {
                    position: index + 1,
                    series_id: format!("7100000000000{id:04}"),
                    title: format!("series-{id}"),
                    ..CatalogShortRankItem::default()
                })
                .collect(),
            ..CatalogShortRankResponse::default()
        };
        let page = V103CatalogProtocol::build_short_rank_page(&response, &resolved)?;
        assert_eq!(
            page.items.iter().map(|item| item.position).collect::<Vec<_>>(),
            vec![321, 322, 323]
        );
        Ok(())
    }

    #[test]
    fn series_detail_accepts_numeric_string_fields()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut body: Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/series_detail_response.json"
        ))?;
        body["data"]["video_data"]["episode_cnt"] = json!("80");
        body["data"]["video_data"]["create_time"] = json!(" 1796380000 ");
        body["data"]["video_data"]["video_list"][0]["vid_index"] = json!("0");
        body["data"]["video_data"]["video_list"][1]["vid_index"] = json!("1");

        let detail = V103CatalogProtocol::default()
            .parse_series_detail_response(200, &serde_json::to_vec(&body)?)?;
        assert_eq!(detail.item.episode_count, 80);
        assert_eq!(detail.created_at_unix, 1_796_380_000);
        assert_eq!(
            detail.episodes.iter().map(|episode| episode.number).collect::<Vec<_>>(),
            vec![1, 2]
        );
        Ok(())
    }

    #[test]
    fn category_landing_accepts_multiline_description()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut body: Value = serde_json::from_slice(include_bytes!(
            "../../../../fixtures/m3/category_landing_response.json"
        ))?;
        body["data"]["category"]["description"] = json!("first line\nsecond line");

        let (landing, _) = V103CatalogProtocol::default()
            .parse_category_landing_response(200, &serde_json::to_vec(&body)?)?;
        assert_eq!(landing.description, "first line\nsecond line");
        Ok(())
    }
}
