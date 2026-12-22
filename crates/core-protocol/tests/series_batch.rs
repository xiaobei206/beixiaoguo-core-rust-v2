use std::collections::BTreeMap;

use core_model::DeviceProfile;
use core_protocol::{CatalogSeriesDetail, V103CatalogProtocol};

const FIRST_ID: &str = "7100000000000201";
const SECOND_ID: &str = "7100000000000202";

fn parsed_fixture() -> Result<BTreeMap<String, CatalogSeriesDetail>, Box<dyn std::error::Error>> {
    V103CatalogProtocol::default()
        .parse_series_batch_response(
            200,
            include_bytes!("../../../fixtures/m3/series_batch_response.json"),
        )
        .map_err(Into::into)
}

#[test]
fn parses_id_keyed_series_batch_fixture() -> Result<(), Box<dyn std::error::Error>> {
    let rows = parsed_fixture()?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[FIRST_ID].item.title, "Batch Lantern");
    assert_eq!(rows[FIRST_ID].episodes.len(), 1);
    assert!(rows[FIRST_ID].episodes[0].playable);
    assert_eq!(rows[SECOND_ID].item.title, "Batch Harbor");
    Ok(())
}

#[test]
fn resolves_trimmed_deduplicated_chunks_and_global_budget() -> Result<(), Box<dyn std::error::Error>>
{
    let protocol = V103CatalogProtocol::default();
    let mut inputs = vec![
        format!(" {SECOND_ID} "),
        FIRST_ID.to_owned(),
        SECOND_ID.to_owned(),
    ];
    let plan = protocol.resolve_series_batch_plan(&inputs, 0)?;
    assert_eq!(plan.ids, vec![SECOND_ID.to_owned(), FIRST_ID.to_owned()]);
    assert_eq!(
        plan.chunks,
        vec![vec![SECOND_ID.to_owned(), FIRST_ID.to_owned()]]
    );
    assert_eq!(plan.request_budget, 10);

    inputs = (0..20)
        .map(|index| format!("71000000000003{index:02}"))
        .collect();
    let plan = protocol.resolve_series_batch_plan(&inputs, 64)?;
    assert_eq!(plan.chunks.len(), 2);
    assert_eq!(plan.chunks[0].len(), 10);
    assert_eq!(plan.chunks[1].len(), 10);
    assert_eq!(plan.request_budget, 64);
    Ok(())
}

#[test]
fn rejects_invalid_inputs_and_budgets_before_request_building()
-> Result<(), Box<dyn std::error::Error>> {
    let protocol = V103CatalogProtocol::default();
    for (ids, budget) in [
        (vec![" bad ".to_owned()], 0),
        ((0..41).map(|_| FIRST_ID.to_owned()).collect(), 0),
        (
            (0..21)
                .map(|index| format!("71000000000004{index:02}"))
                .collect(),
            0,
        ),
        (vec![FIRST_ID.to_owned()], -1),
        (vec![FIRST_ID.to_owned()], 65),
    ] {
        assert!(protocol.resolve_series_batch_plan(&ids, budget).is_err());
    }
    let empty = protocol.resolve_series_batch_plan(&[], 0)?;
    assert!(empty.ids.is_empty());
    Ok(())
}

#[test]
fn shares_one_request_budget_across_preflight_chunks_and_fallback_attempts()
-> Result<(), Box<dyn std::error::Error>> {
    let protocol = V103CatalogProtocol::default();
    let ids = vec![FIRST_ID.to_owned(), SECOND_ID.to_owned()];
    let plan = protocol.resolve_series_batch_plan(&ids, 6)?;
    let mut budget = plan.request_budget_tracker()?;

    // These represent the one operation's device preflight, first batch chunk,
    // V103 host fallback, legacy fallback, second chunk and its final fallback.
    for _phase in 0..6 {
        budget.try_consume_request()?;
    }

    assert_eq!(budget.limit(), 6);
    assert_eq!(budget.used(), 6);
    assert_eq!(budget.remaining(), 0);
    assert!(budget.try_consume_request().is_err());
    Ok(())
}

#[test]
fn rejects_invalid_request_budget_tracker_limits() {
    assert!(core_protocol::CatalogSeriesBatchRequestBudget::new(0).is_err());
    assert!(core_protocol::CatalogSeriesBatchRequestBudget::new(65).is_err());
}

#[test]
fn builder_uses_multi_video_detail_v5_request_contract() -> Result<(), Box<dyn std::error::Error>> {
    let profile: DeviceProfile = serde_json::from_str(include_str!(
        "../../../fixtures/m3/registered_device_profile.json"
    ))?;
    let protocol = V103CatalogProtocol::default();
    let ids = vec![FIRST_ID.to_owned(), SECOND_ID.to_owned()];
    let request = protocol.build_series_batch_request(&profile, &ids, 1_796_382_733_456)?;
    assert_eq!(request.method, "POST");
    assert!(
        request
            .url
            .contains("/novel/player/multi_video_detail/player/v1?")
    );
    assert!(request.url.contains("_rticket=1796382733456"));
    assert!(!request.url.contains("ts="));
    assert!(request.url.contains("version_code=74332"));
    let body = request.body.as_deref().ok_or("request body missing")?;
    let decoded: serde_json::Value = serde_json::from_slice(body)?;
    assert_eq!(decoded["series_id"], format!("{FIRST_ID},{SECOND_ID}"));
    assert_eq!(decoded["dr_scene"], "player");
    assert_eq!(decoded["biz_param"]["source"], 7);
    assert_eq!(decoded["biz_param"]["detail_page_version"], 0);
    assert_eq!(decoded["biz_param"]["use_os_player"], false);
    assert!(
        request
            .headers
            .iter()
            .any(|(name, value)| { name.eq_ignore_ascii_case("x-ss-stub") && value.len() == 32 })
    );
    assert!(request.signed);
    Ok(())
}

#[test]
fn parses_duplicate_data_members_with_go_map_merge_semantics()
-> Result<(), Box<dyn std::error::Error>> {
    let first =
        format!(r#"{{"video_data":{{"series_id_str":"{FIRST_ID}","series_title":"First"}}}}"#);
    let second =
        format!(r#"{{"video_data":{{"series_id_str":"{SECOND_ID}","series_title":"Second"}}}}"#);
    let body = format!(
        r#"{{"code":0,"data":{{"{FIRST_ID}":{first}}},"data":{{"{SECOND_ID}":{second}}}}}"#
    );
    let rows = V103CatalogProtocol::default().parse_series_batch_response(200, body.as_bytes())?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[FIRST_ID].item.title, "First");
    assert_eq!(rows[SECOND_ID].item.title, "Second");

    let reset = format!(
        r#"{{"code":0,"data":{{"{FIRST_ID}":{first}}},"data":null,"data":{{"{SECOND_ID}":{second}}}}}"#
    );
    let rows = V103CatalogProtocol::default().parse_series_batch_response(200, reset.as_bytes())?;
    assert_eq!(rows.len(), 1);
    assert!(!rows.contains_key(FIRST_ID));
    assert!(rows.contains_key(SECOND_ID));
    Ok(())
}

#[test]
fn rejects_over_limit_rows_invalid_rows_and_mismatched_identity() {
    let protocol = V103CatalogProtocol::default();
    let mut keys = Vec::new();
    for index in 0..11 {
        keys.push(format!(r#""71000000000005{index:02}":null"#));
    }
    let oversized = format!(r#"{{"code":0,"data":{{{}}}}}"#, keys.join(","));
    assert!(
        protocol
            .parse_series_batch_response(200, oversized.as_bytes())
            .is_err()
    );

    assert!(protocol.parse_series_batch_response(502, b"{}").is_err());
    assert!(
        protocol
            .parse_series_batch_response(200, b"not-json")
            .is_err()
    );
    assert!(
        protocol
            .parse_series_batch_response(200, br#"{"code":10001,"data":{}}"#,)
            .is_err()
    );
    assert!(
        protocol
            .parse_series_batch_response(200, br#"{"code":0,"data":{"bad":{"video_data":{}}}}"#,)
            .is_err()
    );
    assert!(
        protocol
            .parse_series_batch_response(200, br#"{"code":0,"data":{"7100000000000201":null}}"#,)
            .is_err()
    );
    assert!(
        protocol
            .parse_series_batch_response(
                200,
                br#"{"code":0,"data":{"7100000000000201":{"video_data":{"series_id_str":"7100000000000999","series_title":"Mismatch"}}}}"#,
            )
            .is_err()
    );
    assert!(
        protocol
            .parse_series_batch_response(200, br#"{"code":0,"data":{}} {}"#)
            .is_err()
    );
}

#[test]
fn enforces_depth_limit_and_allows_later_null_to_reset_overflow()
-> Result<(), Box<dyn std::error::Error>> {
    let protocol = V103CatalogProtocol::default();
    for (arrays, expected) in [(63, true), (64, false)] {
        let nested = format!("{}null{}", "[".repeat(arrays), "]".repeat(arrays));
        let row = format!(
            r#"{{"video_data":{{"series_id_str":"{FIRST_ID}","series_title":"Depth"}},"unknown":{nested}}}"#
        );
        let body = format!(r#"{{"code":0,"data":{{"{FIRST_ID}":{row}}}}}"#);
        assert_eq!(
            protocol
                .parse_series_batch_response(200, body.as_bytes())
                .is_ok(),
            expected
        );
    }

    let mut too_many = Vec::new();
    for index in 0..11 {
        too_many.push(format!(r#""71000000000006{index:02}":null"#));
    }
    let reset = format!(
        r#"{{"code":0,"data":{{{}}},"data":null}}"#,
        too_many.join(",")
    );
    assert!(
        protocol
            .parse_series_batch_response(200, reset.as_bytes())?
            .is_empty()
    );
    Ok(())
}

#[test]
fn reorders_sparse_results_and_rejects_unrequested_rows() -> Result<(), Box<dyn std::error::Error>>
{
    let protocol = V103CatalogProtocol::default();
    let ids = vec![SECOND_ID.to_owned(), FIRST_ID.to_owned()];
    let plan = protocol.resolve_series_batch_plan(&ids, 0)?;
    let rows = parsed_fixture()?;
    let output = plan.ordered_results(&rows)?;
    assert_eq!(output[0].item.id, SECOND_ID);
    assert_eq!(output[1].item.id, FIRST_ID);

    let sparse = BTreeMap::from([(FIRST_ID.to_owned(), rows[FIRST_ID].clone())]);
    let output = plan.ordered_results(&sparse)?;
    assert_eq!(output.len(), 1);
    assert_eq!(output[0].item.id, FIRST_ID);

    let unrequested = BTreeMap::from([("7100000000000999".to_owned(), rows[FIRST_ID].clone())]);
    assert!(plan.ordered_results(&unrequested).is_err());
    Ok(())
}
