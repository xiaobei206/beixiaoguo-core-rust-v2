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
    #[test]
    fn discover_accepts_stringified_video_detail_in_preflight_and_append()
    -> Result<(), Box<dyn std::error::Error>> {
        let cover = "https://cover.invalid/path.jpg?x-expires=1735689600";
        let detail = json!({
            "series_title": "Synthetic Detail",
            "series_cover": cover,
            "series_intro": "Fixture intro",
            "episode_cnt": 2,
            "video_list": []
        });
        let video = json!({
            "series_id_str": "123457",
            "title": "Fallback",
            "cover": cover,
            "episode_cnt": 2,
            "video_detail": serde_json::to_string(&detail)?
        });
        let cells = json!([{ "video_data": [video.clone()] }]);
        let mut aggregate = 0;
        preflight_discover_cells(Some(&cells), 0, &mut aggregate)?;

        let mut items = Vec::new();
        append_discover_video(&video, &mut items)?;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Synthetic Detail");
        assert_eq!(items[0].episode_count, 2);
        Ok(())
    }


    #[test]
    fn discover_accepts_stringified_cell_level_video_detail()
    -> Result<(), Box<dyn std::error::Error>> {
        let cell_detail = json!({
            "video_detail_list": [{
                "series_id_str": "123458",
                "series_title": "Cell Detail Card",
                "episode_cnt": 5
            }]
        });
        let cells = json!([{ "video_detail": serde_json::to_string(&cell_detail)? }]);
        let mut aggregate = 0;
        preflight_discover_cells(Some(&cells), 0, &mut aggregate)?;
        assert_eq!(aggregate, 2);

        let mut items = Vec::new();
        let mut nodes = 0;
        parse_discover_cells(Some(&cells), &mut items, 0, &mut nodes)?;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Cell Detail Card");
        Ok(())
    }


}
