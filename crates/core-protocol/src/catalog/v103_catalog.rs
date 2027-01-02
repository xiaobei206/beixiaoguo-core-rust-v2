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
                if raw_details > SHORT_RANK_TOTAL_DETAIL_LIMIT {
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
        let base_position = options.offset.max(options.seen.len());
        for mut item in checked.items {
            let id = if item.series_id.is_empty() {
                item.actor_id.clone()
            } else {
                item.series_id.clone()
            };
            if !seen_set.insert(id.clone()) {
                continue;
            }
            item.position = base_position
                .saturating_add(items.len())
                .saturating_add(1);
            items.push(item);
            if !id.is_empty() {
                next_seen.push(id);
            }
        }
        if next_seen.len() > SHORT_RANK_SEEN_LIMIT {
            // Keep a sliding dedupe window so deep pagination remains available.
            let excess = next_seen.len() - SHORT_RANK_SEEN_LIMIT;
            next_seen.drain(..excess);
        }
        let mut cursor = String::new();
        if checked.has_more {
            if checked.next_offset <= options.offset
                || items.is_empty()
                || next_seen.is_empty()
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

        // Red Fruit's live album_detail payload uses title/intro/cover, while
        // conventional catalog payloads may use album_title/album_intro/album_cover.
        let title = strict_optional_text(
            object.get("album_title").or_else(|| object.get("title")),
            "catalog.album.title",
        )?
        .trim()
        .to_owned();
        let description = strict_optional_text(
            object.get("album_intro").or_else(|| object.get("intro")),
            "catalog.album.description",
        )?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
        let cover_url = strict_optional_text(
            object.get("album_cover").or_else(|| object.get("cover")),
            "catalog.album.cover_url",
        )?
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
        let (season_rows_value, is_episode_collection) = match object.get("series_list") {
            Some(value) if !value.is_null() => (Some(value), false),
            _ => match object.get("video_detail_list") {
                Some(value) if !value.is_null() => (Some(value), true),
                _ => (object.get("video_list"), false),
            },
        };
        let season_row_limit = if is_episode_collection {
            CATALOG_ALBUM_ENTRY_LIMIT
        } else {
            100
        };
        let season_rows = object_list_limited(
            season_rows_value,
            season_row_limit,
            "catalog.album.seasons",
        )?;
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
            let max_season_index = if is_episode_collection {
                CATALOG_ALBUM_ENTRY_LIMIT as i64
            } else {
                1_000
            };
            let raw_season_index = bounded_wire_int(
                row.get("season_index"),
                max_season_index,
                "catalog.album.season_index",
            )?;
            let child_video_index = row
                .get("video_list")
                .and_then(Value::as_array)
                .and_then(|videos| videos.first())
                .and_then(|video| video.get("vid_index"))
                .and_then(|value| integer(Some(value)).ok().flatten())
                .unwrap_or(0);
            let season_index = if raw_season_index > 0 {
                raw_season_index
            } else if is_episode_collection {
                if child_video_index > 0 {
                    child_video_index
                } else {
                    i64::try_from(index + 1)
                        .map_err(|_| protocol("catalog.album.season_index"))?
                }
            } else {
                raw_season_index
            };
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
            if index >= season_row_limit {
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
            is_episode_collection,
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
        Self::parse_series_detail_data(data)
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
            let detail = Self::parse_series_detail_data(object)?;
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
            let show_type = if show_type_text.is_empty() {
                0
            } else {
                show_type_text
                    .parse::<i64>()
                    .map_err(|_| protocol("catalog.series_seasons.show_type"))?
            };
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
                if aggregate_rows > SERIES_RECOMMENDATIONS_TOTAL_ROW_LIMIT {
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
                Value::String(encoded) => {
                    let encoded = encoded.trim();
                    if encoded.is_empty() {
                        continue;
                    }
                    serde_json::from_str::<Value>(encoded)
                        .map_err(|_| protocol("catalog.hot_search.lynx_decode"))?
                }
                Value::Array(_) | Value::Object(_) => raw_lynx.clone(),
                Value::Null => continue,
                _ => return Err(protocol("catalog.hot_search.lynx_type")),
            };
            // Search's Lynx payload is a mixed component stream: some entries are
            // banners/history/activity objects, while hot-search cells are arrays.
            // Accept both the normal array and a single-cell object, and unwrap
            // common container aliases without discarding the later hot board.
            let cells: &[Value] = match &lynx_value {
                Value::Null => continue,
                Value::Array(items) => items.as_slice(),
                Value::Object(object) => {
                    let looks_like_cell = |value: &Value| {
                        value.as_object().is_some_and(|cell| {
                            cell.contains_key("video_data") || cell.contains_key("cell_data")
                        })
                    };
                    if object.contains_key("video_data") || object.contains_key("cell_data") {
                        std::slice::from_ref(&lynx_value)
                    } else if let Some(items) = ["cells", "list", "data", "items"]
                        .into_iter()
                        .find_map(|key| {
                            object.get(key).and_then(Value::as_array).filter(|rows| {
                                rows.iter().any(&looks_like_cell)
                            })
                        })
                    {
                        items.as_slice()
                    } else {
                        // Not a hot-search cell (for example, a search banner).
                        continue;
                    }
                }
                _ => return Err(protocol("catalog.hot_search.lynx_cells")),
            };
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

        if integer(object.get("content_type")).ok().flatten() == Some(1003) {
            let album = match object.get("album_info").and_then(Value::as_object) {
                Some(album) => album,
                None => return Ok(()),
            };
            let requested_id = preferred_wire_string(album.get("album_id_str"), album.get("album_id"))
                .unwrap_or_default();
            let fallback_id = preferred_wire_string(object.get("series_id_str"), object.get("series_id"))
                .unwrap_or_default();
            let album_id = if valid_catalog_series_id(&requested_id) { requested_id } else { fallback_id };
            let album_title = album.get("album_title").or_else(|| album.get("title"))
                .and_then(Value::as_str).unwrap_or_default().trim();
            let album_title = if album_title.is_empty() {
                object.get("title").and_then(Value::as_str).unwrap_or_default().trim()
            } else { album_title };
            if !valid_catalog_series_id(&album_id) || album_title.is_empty() {
                return Ok(());
            }
            let mut cover = album.get("album_cover").or_else(|| album.get("cover"))
                .and_then(Value::as_str).unwrap_or_default().to_owned();
            if cover.is_empty() {
                cover = object.get("cover").and_then(Value::as_str).unwrap_or_default().to_owned();
            }
            let description = album.get("album_intro").or_else(|| album.get("intro"))
                .and_then(Value::as_str).unwrap_or_default().trim().to_owned();
            let episode_count = integer(album.get("episode_cnt")).ok().flatten()
                .filter(|count| *count > 0 && *count <= 100_000).unwrap_or(0);
            page.items.get_or_insert_with(Vec::new).push(CatalogItem {
                id: album_id,
                title: album_title.to_owned(),
                description,
                cover_expires_at: cover_expiry(&cover).unwrap_or_default(),
                cover_url: cover,
                episode_count,
                is_album: true,
            });
            if page.items.as_ref().map_or(0, |items| items.len()) > COLLECTION_LIMIT {
                return Err(protocol("catalog.search.items_limit"));
            }
            return Ok(());
        }

        // Some server variants stringify video_detail instead of returning an object.
        // Accept valid object JSON; null, empty and malformed strings are skipped safely.
        let detail_value: Option<std::borrow::Cow<'_, Value>> = match object.get("video_detail") {
            Some(value @ Value::Object(_)) => Some(std::borrow::Cow::Borrowed(value)),
            Some(Value::String(raw)) if !raw.trim().is_empty() => {
                serde_json::from_str::<Value>(raw)
                    .ok()
                    .map(std::borrow::Cow::Owned)
            }
            _ => None,
        };
        let detail = detail_value.as_deref().and_then(Value::as_object);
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
                is_album: false,
            };
            page.items.get_or_insert_with(Vec::new).push(item);
            if page.items.as_ref().map_or(0, |items| items.len()) > COLLECTION_LIMIT {
                return Err(protocol("catalog.search.items_limit"));
            }
            return Ok(());
        }

        // Some collection cards contain nested short-drama cards rather than a
        // directly playable series. Upstream search variants place these rows under
        // either video_detail.video_detail_list or album_info.video_detail_list.
        let album_info = object.get("album_info").and_then(Value::as_object);
        let nested_cards = detail
            .and_then(|value| value.get("video_detail_list"))
            .and_then(Value::as_array)
            .or_else(|| {
                album_info
                    .and_then(|album| album.get("video_detail_list"))
                    .and_then(Value::as_array)
            });
        let Some(cards) = nested_cards else {
            return Ok(());
        };
        let album_episode_count = album_info
            .and_then(|album| integer(album.get("episode_cnt")).ok().flatten())
            .unwrap_or(0);
        // An album-level episode count is only unambiguous when it contains one
        // nested series; never copy the total across multiple child series.
        let inherit_album_episode_count = cards.len() == 1 && album_episode_count > 0;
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
            let child_episode_count = integer(object.get("episode_cnt"))
                .ok()
                .flatten()
                .unwrap_or(0);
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
                episode_count: if child_episode_count > 0 {
                    child_episode_count
                } else if inherit_album_episode_count {
                    album_episode_count
                } else {
                    0
                },
                is_album: false,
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

    fn parse_series_detail_data(
        data: &serde_json::Map<String, Value>,
    ) -> Result<CatalogSeriesDetail, CoreError> {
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
            || has_disallowed_control_chars(&intro)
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
        let heat = series_detail_flexible_nonnegative_wire_int(video.get("hot_score"));
        let play_count = series_detail_flexible_nonnegative_wire_int(video.get("series_play_cnt"));
        let follow_count = series_detail_flexible_nonnegative_wire_int(video.get("followed_cnt"));
        let digg_count = series_detail_flexible_nonnegative_wire_int(video.get("digg_cnt"));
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
                is_album: false,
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
}

fn series_detail_json_int(value: Option<&Value>, op: &str) -> Result<i64, CoreError> {
    match value {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Number(number)) => number.as_i64().ok_or_else(|| protocol(op)),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Ok(0)
            } else {
                trimmed.parse::<i64>().map_err(|_| protocol(op))
            }
        }
        _ => Err(protocol(op)),
    }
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
        let raw_title = strict_optional_text(
            object.get("title"),
            "catalog.series_detail.episode_title",
        )?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
        let title = if raw_title.is_empty() || raw_title == series_intro || repeated_title {
            format!("第{number}集")
        } else {
            raw_title
        };
        if title.len() > SERIES_DETAIL_TEXT_LIMIT || has_control_chars(&title) {
            return Err(protocol("catalog.series_detail.episode_title"));
        }
        let duration = match object.get("duration") {
            None | Some(Value::Null) => 0,
            Some(Value::Number(number)) => number
                .as_i64()
                .or_else(|| {
                    number.as_f64()
                        .filter(|value| value.is_finite() && *value >= 0.0 && *value <= i64::MAX as f64)
                        .map(|value| value.round() as i64)
                })
                .ok_or_else(|| protocol("catalog.series_detail.episode_duration"))?,
            Some(Value::String(text)) if text.trim().is_empty() => 0,
            Some(Value::String(text)) => text
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite() && *value >= 0.0 && *value <= i64::MAX as f64)
                .map(|value| value.round() as i64)
                .ok_or_else(|| protocol("catalog.series_detail.episode_duration"))?,
            _ => return Err(protocol("catalog.series_detail.episode_duration")),
        };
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
        let comment_count = series_detail_flexible_nonnegative_wire_int(object.get("comment_count"));
        let digg_count = series_detail_flexible_nonnegative_wire_int(object.get("digged_count"));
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
        if description.len() > 4096 || has_disallowed_control_chars(&description) {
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
            is_album: false,
        });
    }
    Ok(items)
}

const HOT_OUTER_LIMIT: usize = 40;
const HOT_CELL_LIMIT: usize = 40;
const HOT_ROW_LIMIT: usize = 100;
const HOT_BOARD_LIMIT: usize = 50;
const HOT_TOPIC_LIMIT: usize = 50;
const HOT_TEXT_LIMIT: usize = 1024;
const HOT_COVER_LIMIT: usize = 2048;
const HOT_AGGREGATE_LIMIT: usize = 2_000;

fn parse_hot_items(rows: &[Value]) -> Result<Vec<CatalogHotItem>, CoreError> {
    if rows.len() > HOT_ROW_LIMIT {
        return Err(protocol("catalog.hot_search.row_limit"));
    }
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let row = row
            .as_object()
            .ok_or_else(|| protocol("catalog.hot_search.row"))?;
        let series_id = preferred_wire_string(row.get("series_id_str"), row.get("series_id"))?;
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
        || has_disallowed_control_chars(&entry.description)
        || entry.heat.len() > NEW_RELEASES_TEXT_LIMIT
        || has_control_chars(&entry.heat)
        || entry.note.len() > NEW_RELEASES_TEXT_LIMIT
        || has_disallowed_control_chars(&entry.note)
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

fn has_disallowed_control_chars(value: &str) -> bool {
    value.chars().any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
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
        || has_disallowed_control_chars(&result.description)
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
