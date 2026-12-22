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
