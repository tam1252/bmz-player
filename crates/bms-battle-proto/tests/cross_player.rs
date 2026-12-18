//! J1 (docs/battle.md 16.5, bms-battle-proto): the fields added for other players (16.1) and
//! `lane_hash` (link protocol 3.7). New fields are optional: they round-trip when set, are not
//! written when unset, and JSON from an older player still parses.

use bms_battle_proto::{
    LayoutNote, LinkCommand, LinkEvent, PROTOCOL, PeerMessage, PlayStart, cap, lane_hash,
    layout_hash,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::fmt::Debug;

fn note(id: u32, time_us: i64, lane: u8, kind: u8, end_time_us: i64) -> LayoutNote {
    LayoutNote { id, time_us, lane, kind, end_time_us }
}

fn chart() -> bms_battle_proto::ChartInfo {
    bms_battle_proto::ChartInfo {
        sha256: "ab".repeat(32),
        md5: String::new(),
        title: "Title".to_string(),
        subtitle: String::new(),
        artist: String::new(),
        key_mode: "7k".to_string(),
        level: None,
    }
}

fn play_start(notes: Vec<LayoutNote>) -> PlayStart {
    PlayStart {
        play_id: 1,
        chart: chart(),
        total_notes: notes.len() as u32,
        arrange: "off".to_string(),
        arrange_2p: "off".to_string(),
        double_option: "off".to_string(),
        seed: 0,
        armed: false,
        ln_policy: "ln".to_string(),
        rule_mode: "Lr2".to_string(),
        gauge: "Normal".to_string(),
        end_time_us: 2_000_000,
        lane_count: 8,
        scratch_lanes: vec![0],
        layout_hash: layout_hash(&notes),
        lane_hash: None,
        time_offset_us: None,
        mirror: false,
        lr2_seed: None,
        notes,
    }
}

/// Serializes `value`, reads it back, and checks the round trip. Returns the JSON.
fn round_trip<T>(value: &T) -> Value
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let json = serde_json::to_value(value).expect("serialize");
    let back: T = serde_json::from_value(json.clone()).expect("deserialize");
    assert_eq!(&back, value, "round trip changed the value: {json}");
    json
}

// ---------------------------------------------------------------------------------------------
// Optional fields: written when set, not written when unset, round-trip either way.
// ---------------------------------------------------------------------------------------------

#[test]
fn j1_play_start_with_lane_hash_and_time_offset_round_trips() {
    let notes = vec![note(0, 1_000_000, 1, 0, 0), note(1, 1_250_000, 2, 1, 1_500_000)];
    let mut start = play_start(notes.clone());
    start.lane_hash = Some(lane_hash(&notes));
    start.time_offset_us = Some(1_234_000);
    let json = round_trip(&start);
    assert_eq!(json["lane_hash"], lane_hash(&notes));
    assert_eq!(json["time_offset_us"], 1_234_000);
}

#[test]
fn j1_play_start_without_the_new_fields_does_not_write_them() {
    let json = round_trip(&play_start(vec![note(0, 1, 1, 0, 0)]));
    assert!(json.get("lane_hash").is_none(), "absent, not null: {json}");
    assert!(json.get("time_offset_us").is_none(), "absent, not null: {json}");
}

#[test]
fn j1_old_play_start_json_without_the_new_fields_still_parses() {
    let mut json = serde_json::to_value(play_start(vec![note(0, 1, 1, 0, 0)])).unwrap();
    let object = json.as_object_mut().expect("object");
    object.remove("lane_hash");
    object.remove("time_offset_us");
    let parsed: PlayStart = serde_json::from_value(json).expect("old play_start parses");
    assert_eq!(parsed.lane_hash, None);
    assert_eq!(parsed.time_offset_us, None);
    assert_eq!(parsed.notes.len(), 1);
}

#[test]
fn j1_hello_engine_round_trips_and_is_absent_when_unset() {
    let with = LinkEvent::Hello {
        protocol: PROTOCOL,
        app: "openlr2".to_string(),
        version: "x".to_string(),
        caps: vec![cap::QUERY_CHART.to_string()],
        player_name: None,
        engine: Some("lr2".to_string()),
    };
    let json = round_trip(&with);
    assert_eq!(json["engine"], "lr2");

    let without = LinkEvent::Hello {
        protocol: PROTOCOL,
        app: "bmz-player".to_string(),
        version: "x".to_string(),
        caps: Vec::new(),
        player_name: None,
        engine: None,
    };
    let json = round_trip(&without);
    assert!(json.get("engine").is_none(), "absent, not null: {json}");
}

#[test]
fn j1_old_hello_without_engine_parses_as_none() {
    let event: LinkEvent = serde_json::from_value(json!({
        "type": "hello",
        "protocol": 1,
        "app": "bmz-player",
        "version": "0.5.2",
    }))
    .expect("old hello parses");
    assert!(matches!(event, LinkEvent::Hello { engine: None, .. }));
}

#[test]
fn j1_query_and_start_chart_md5_round_trip_and_are_absent_when_unset() {
    let query = LinkCommand::QueryChart {
        request_id: 1,
        sha256: "ef".repeat(32),
        md5: Some("cd".repeat(16)),
    };
    let json = round_trip(&query);
    assert_eq!(json["md5"], "cd".repeat(16));

    let start =
        LinkCommand::StartChart { request_id: 2, sha256: "ef".repeat(32), md5: None, hold: false };
    let json = round_trip(&start);
    assert!(json.get("md5").is_none(), "absent, not null: {json}");

    // A command from a version without md5 still parses.
    let old: LinkCommand =
        serde_json::from_value(json!({"type": "query_chart", "request_id": 3, "sha256": "ef"}))
            .expect("old query_chart parses");
    assert!(matches!(old, LinkCommand::QueryChart { md5: None, .. }));
}

#[test]
fn j1_peer_hello_engine_and_app_round_trip_and_old_hello_parses() {
    let full = PeerMessage::Hello {
        build: None,
        session: None,
        protocol: PROTOCOL,
        version: "0.1.0".to_string(),
        name: "alice".to_string(),
        caps: Vec::new(),
        engine: Some("lr2".to_string()),
        app: Some("openlr2".to_string()),
    };
    let json = round_trip(&full);
    assert_eq!(json["engine"], "lr2");
    assert_eq!(json["app"], "openlr2");

    let bare = PeerMessage::Hello {
        build: None,
        session: None,
        protocol: PROTOCOL,
        version: "0.1.0".to_string(),
        name: "alice".to_string(),
        caps: Vec::new(),
        engine: None,
        app: None,
    };
    let json = round_trip(&bare);
    assert!(json.get("engine").is_none() && json.get("app").is_none(), "{json}");

    let old: PeerMessage = serde_json::from_value(json!({
        "type": "hello",
        "protocol": 1,
        "version": "0.5.2",
        "name": "bob",
    }))
    .expect("old peer hello parses");
    assert!(matches!(old, PeerMessage::Hello { engine: None, app: None, .. }));
}

#[test]
fn j1_unknown_fields_in_the_new_messages_are_ignored() {
    // A later version may add fields: they are read past, not rejected.
    let parsed: LinkCommand = serde_json::from_value(json!({
        "type": "start_chart",
        "request_id": 4,
        "sha256": "ef",
        "md5": "cd",
        "future_field": [1, 2, 3],
    }))
    .expect("unknown field is ignored");
    assert!(matches!(parsed, LinkCommand::StartChart { hold: false, .. }));
}

// ---------------------------------------------------------------------------------------------
// lane_hash: time independent, sensitive to lanes and to kinds.
// ---------------------------------------------------------------------------------------------

#[test]
fn j1_lane_hash_is_the_same_when_only_the_times_differ() {
    let a = vec![note(0, 1_000_000, 1, 0, 0), note(1, 1_500_000, 2, 1, 1_900_000)];
    // Same lanes and kinds in the same order, other times (for example rounded differently).
    let b = vec![note(7, 1_000_123, 1, 0, 0), note(9, 1_500_456, 2, 1, 1_900_789)];
    assert_eq!(lane_hash(&a), lane_hash(&b));
    // layout_hash includes the times, so it differs for the same pair.
    assert_ne!(layout_hash(&a), layout_hash(&b));
}

#[test]
fn j1_lane_hash_changes_when_a_lane_changes() {
    let a = vec![note(0, 1_000_000, 1, 0, 0), note(1, 2_000_000, 2, 0, 0)];
    let b = vec![note(0, 1_000_000, 1, 0, 0), note(1, 2_000_000, 3, 0, 0)];
    assert_ne!(lane_hash(&a), lane_hash(&b));
}

#[test]
fn j1_lane_hash_changes_when_a_kind_changes() {
    let a = vec![note(0, 1_000_000, 1, 0, 0)];
    let b = vec![note(0, 1_000_000, 1, 1, 1_500_000)];
    assert_ne!(lane_hash(&a), lane_hash(&b));
}

#[test]
fn j1_lane_hash_ignores_the_note_ids_and_the_input_order() {
    let a = vec![note(0, 1_000_000, 1, 0, 0), note(1, 2_000_000, 2, 0, 0)];
    let b = vec![note(42, 2_000_000, 2, 0, 0), note(43, 1_000_000, 1, 0, 0)];
    assert_eq!(lane_hash(&a), lane_hash(&b));
}

#[test]
fn j1_lane_hash_is_64_lowercase_hex_and_differs_from_the_empty_chart_for_notes() {
    let notes = vec![note(0, 1_000_000, 1, 0, 0)];
    let hash = lane_hash(&notes);
    assert_eq!(hash.len(), 64);
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    assert_ne!(hash, lane_hash(&[]));
}

#[test]
fn j1_lane_hash_matches_the_documented_byte_layout() {
    // 3.7: lane (u8) and kind (u8) per note, in the order of (time_us, lane, kind, end_time_us).
    use sha2::{Digest, Sha256};
    let notes = vec![note(5, 2_000_000, 3, 0, 0), note(6, 1_000_000, 1, 1, 1_400_000)];
    let mut hasher = Sha256::new();
    hasher.update([1_u8, 1]);
    hasher.update([3_u8, 0]);
    let expected: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(lane_hash(&notes), expected);
}

#[test]
fn k2_fixed_inputs_match_the_openlr2_values() {
    // Same input and expected values as tests/battle_link_tests.cpp in OpenLR2 (battle-openlr2.md 4.1 K2).
    let notes = vec![
        note(0, 2_500_000, 2, 0, 0),
        note(1, 1_000_000, 1, 0, 0),
        note(2, 1_000_000, 0, 0, 0),
        note(3, 1_500_000, 3, 1, 2_000_000),
    ];
    assert_eq!(
        layout_hash(&notes),
        "1e8a15829239a6125db74e7e8673de5395c4634d6ec7cda47530654f38479c4b"
    );
    assert_eq!(
        lane_hash(&notes),
        "c20925ca70c0d41defb98ef854f66e4f101e9eed45959d4bed1411d5f5944b35"
    );
}
