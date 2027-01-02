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
            || has_disallowed_control_chars(&description)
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
            "count": PERSON_REQUEST_COUNT,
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
                || has_disallowed_control_chars(&description)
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
            "limit": SHORT_FILTER_REQUEST_LIMIT,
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
            if description.len() > 4096 || has_disallowed_control_chars(&description) {
                return Err(protocol("catalog.short_filter.description"));
            }
            items.push(CatalogItem {
                id,
                title,
                description,
                cover_url: cover_url.clone(),
                cover_expires_at: cover_expiry(&cover_url).unwrap_or_default(),
                episode_count,
                is_album: false,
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
                let excess = seen.len() - SHORT_FILTER_SEEN_LIMIT;
                seen.drain(..excess);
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
            || has_disallowed_control_chars(&item.description)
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
