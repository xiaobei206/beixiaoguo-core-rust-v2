use core_protocol::{CatalogSecondaryInfo, V103CatalogProtocol};

#[test]
fn parses_series_detail_golden_and_preserves_future_secondary_kinds()
-> Result<(), Box<dyn std::error::Error>> {
    let protocol = V103CatalogProtocol::default();
    let response = include_bytes!("../../../fixtures/m3/series_detail_response.json");
    let detail = protocol.parse_series_detail_response(200, response)?;

    assert_eq!(detail.item.id, "7100000000000101");
    assert_eq!(detail.follow_count, 43_210);
    assert_eq!(detail.episodes.len(), 2);
    assert!(detail.episodes[0].playable);
    assert!(detail.episodes[0].playability_known);
    assert!(!detail.episodes[1].playable);
    assert!(detail.episodes[1].playability_known);
    assert!(detail.secondary_infos.contains(&CatalogSecondaryInfo {
        kind: 9001,
        text: "未来元数据".to_owned(),
        schema: "douyin://unknown/schema".to_owned(),
    }));
    Ok(())
}

#[test]
fn missing_disable_play_is_not_assumed_playable() -> Result<(), Box<dyn std::error::Error>> {
    let protocol = V103CatalogProtocol::default();
    let response =
        include_bytes!("../../../fixtures/m3/series_detail_unknown_playability_response.json");
    let detail = protocol.parse_series_detail_response(200, response)?;

    assert_eq!(detail.episodes.len(), 1);
    assert!(!detail.episodes[0].playable);
    assert!(!detail.episodes[0].playability_known);
    Ok(())
}

#[test]
fn rejects_invalid_disable_play_and_secondary_kind() {
    let protocol = V103CatalogProtocol::default();
    let invalid_playability = br#"{"code":0,"data":{"video_data":{"series_id_str":"7100000000000101","series_title":"Fixture","video_list":[{"vid":"7200000000000101","vid_index":1,"disable_play":"false"}]}}}"#;
    let invalid_kind = br#"{"code":0,"data":{"video_data":{"series_id_str":"7100000000000101","series_title":"Fixture","secondary_infos":[{"content":"bad","data_type":10001}]}}}"#;

    assert!(
        protocol
            .parse_series_detail_response(200, invalid_playability)
            .is_err()
    );
    assert!(
        protocol
            .parse_series_detail_response(200, invalid_kind)
            .is_err()
    );
}

#[test]
fn builds_series_detail_with_playback_v5_query_and_headers()
-> Result<(), Box<dyn std::error::Error>> {
    let profile: core_model::DeviceProfile = serde_json::from_str(include_str!(
        "../../../fixtures/m3/registered_device_profile.json"
    ))?;
    let request = V103CatalogProtocol::default().build_series_detail_request(
        &profile,
        "7100000000000101",
        1_796_382_733_456,
    )?;

    assert_eq!(request.method, "POST");
    assert!(request.url.contains("/novel/player/video_detail/v1/?"));
    assert!(request.url.contains("_rticket=1796382733456"));
    assert!(!request.url.contains("ts="));
    assert!(request.url.contains("version_code=74332"));
    let body = request.body.as_deref().ok_or("request body missing")?;
    let decoded: serde_json::Value = serde_json::from_slice(body)?;
    assert_eq!(decoded["series_id"], "7100000000000101");
    assert_eq!(decoded["biz_param"]["video_id_type"], 1);
    assert!(
        request
            .headers
            .iter()
            .any(|(name, value)| { name.eq_ignore_ascii_case("x-ss-stub") && value.len() == 32 })
    );
    Ok(())
}

#[test]
fn parses_short_drama_series_with_more_than_one_hundred_episodes_with_a_hard_limit()
-> Result<(), Box<dyn std::error::Error>> {
    let protocol = V103CatalogProtocol::default();
    let template: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../../fixtures/m3/series_detail_response.json"
    ))?;
    let build_response = |count: usize| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut root = template.clone();
        let base_episode = root["data"]["video_data"]["video_list"][0].clone();
        let mut episodes = Vec::with_capacity(count);
        for index in 0..count {
            let mut episode = base_episode.clone();
            episode["vid"] = serde_json::json!(format!("72{:014}", index + 1000));
            episode["vid_index"] = serde_json::json!(index);
            episodes.push(episode);
        }
        root["data"]["video_data"]["episode_cnt"] = serde_json::json!(count);
        root["data"]["video_data"]["video_list"] = serde_json::Value::Array(episodes);
        Ok(serde_json::to_vec(&root)?)
    };

    let response = build_response(120)?;
    let detail = protocol.parse_series_detail_response(200, &response)?;
    assert_eq!(detail.episodes.len(), 120);

    let over_limit = build_response(2_001)?;
    assert!(
        protocol
            .parse_series_detail_response(200, &over_limit)
            .is_err()
    );
    Ok(())
}

#[test]
fn tolerates_flexible_optional_followed_count_values() -> Result<(), Box<dyn std::error::Error>> {
    let protocol = V103CatalogProtocol::default();
    let template: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../../fixtures/m3/series_detail_response.json"
    ))?;
    let cases = [
        ("integer", Some(serde_json::json!(43210)), 43_210),
        ("numeric string", Some(serde_json::json!("43210")), 43_210),
        (
            "padded numeric string",
            Some(serde_json::json!(" 43210 ")),
            43_210,
        ),
        ("integral float", Some(serde_json::json!(43210.0)), 43_210),
        ("negative", Some(serde_json::json!(-1)), 0),
        ("invalid string", Some(serde_json::json!("many")), 0),
        ("object", Some(serde_json::json!({"count": 43210})), 0),
        ("boolean", Some(serde_json::json!(true)), 0),
        ("null", Some(serde_json::Value::Null), 0),
        ("missing", None, 0),
    ];

    for (name, value, expected) in cases {
        let mut response = template.clone();
        let video = response
            .pointer_mut("/data/video_data")
            .and_then(serde_json::Value::as_object_mut)
            .ok_or("series detail fixture is missing data.video_data")?;
        if let Some(value) = value {
            video.insert("followed_cnt".to_owned(), value);
        } else {
            video.remove("followed_cnt");
        }
        let body = serde_json::to_vec(&response)?;
        let detail = protocol.parse_series_detail_response(200, &body)?;
        assert_eq!(detail.follow_count, expected, "{name}");
    }
    Ok(())
}
