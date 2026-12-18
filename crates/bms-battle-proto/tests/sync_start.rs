//! F1 (docs/battle.md 14.4): wire format of the synchronized start (section 14): `caps` in both
//! hello messages, `StartChart.hold`, `start_ready`, `release_start`, peer `start_ready` /
//! `release` / `ping` / `pong`. Round trips, and old JSON without the new fields still parses.

use bms_battle_proto::{LinkCommand, LinkEvent, PeerMessage};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::fmt::Debug;

fn round_trip<T>(value: &T) -> Value
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let text = serde_json::to_string(value).expect("serialize");
    let back: T = serde_json::from_str(&text).expect("deserialize");
    assert_eq!(&back, value, "round trip changed the value; json = {text}");
    serde_json::from_str(&text).expect("parse as Value")
}

fn parse_link_event(text: &str) -> LinkEvent {
    serde_json::from_str(text).expect("link event parses")
}

fn parse_link_command(text: &str) -> LinkCommand {
    serde_json::from_str(text).expect("link command parses")
}

fn parse_peer(text: &str) -> PeerMessage {
    serde_json::from_str(text).expect("peer message parses")
}

#[test]
fn f1_link_hello_caps_round_trip_and_are_written_when_set() {
    let json = round_trip(&LinkEvent::Hello {
        protocol: 1,
        app: "bmz-player".to_string(),
        version: "0.5.3".to_string(),
        caps: vec!["start_hold".to_string()],
        player_name: None,
        engine: None,
    });
    assert_eq!(json["type"], "hello");
    assert_eq!(json["caps"], json!(["start_hold"]));

    let json = round_trip(&LinkEvent::Hello {
        protocol: 1,
        app: "bmz-player".to_string(),
        version: "0.5.3".to_string(),
        caps: Vec::new(),
        player_name: None,
        engine: None,
    });
    assert!(json.get("caps").is_none() || json["caps"] == json!([]));
}

#[test]
fn f1_old_link_hello_without_caps_parses_with_empty_caps() {
    let hello =
        parse_link_event(r#"{"type":"hello","protocol":1,"app":"bmz-player","version":"0.5.2"}"#);
    assert!(matches!(hello, LinkEvent::Hello { ref caps, .. } if caps.is_empty()));
}

#[test]
fn f1_start_chart_hold_round_trips_and_defaults_to_false() {
    let json = round_trip(&LinkCommand::StartChart {
        request_id: 12,
        sha256: "ef".repeat(32),
        md5: None,
        hold: true,
    });
    assert_eq!(json["type"], "start_chart");
    assert_eq!(json["hold"], true);

    let json = round_trip(&LinkCommand::StartChart {
        request_id: 12,
        sha256: "ef".repeat(32),
        md5: None,
        hold: false,
    });
    assert_eq!(json["hold"], false);

    let legacy = parse_link_command(r#"{"type":"start_chart","request_id":4,"sha256":"ab"}"#);
    assert!(matches!(legacy, LinkCommand::StartChart { request_id: 4, hold: false, .. }));
}

#[test]
fn f1_start_ready_and_release_start_round_trip() {
    let json = round_trip(&LinkEvent::StartReady { request_id: 77 });
    assert_eq!(json["type"], "start_ready");
    assert_eq!(json["request_id"], 77);

    let json = round_trip(&LinkCommand::ReleaseStart { lead_ms: 2000 });
    assert_eq!(json["type"], "release_start");
    assert_eq!(json["lead_ms"], 2000);
}

#[test]
fn f1_peer_hello_caps_round_trip_and_old_hello_parses() {
    let json = round_trip(&PeerMessage::Hello {
        build: None,
        session: None,
        protocol: 1,
        version: "0.1.0".to_string(),
        name: "alice".to_string(),
        caps: vec!["sync_start".to_string()],
        engine: None,
        app: None,
    });
    assert_eq!(json["type"], "hello");
    assert_eq!(json["caps"], json!(["sync_start"]));

    let old = parse_peer(r#"{"type":"hello","protocol":1,"version":"0.1.0","name":"bob"}"#);
    assert!(matches!(old, PeerMessage::Hello { ref caps, .. } if caps.is_empty()));
}

#[test]
fn f1_peer_start_ready_release_ping_pong_round_trip() {
    let json = round_trip(&PeerMessage::StartReady { round: 3 });
    assert_eq!(json, json!({"type": "start_ready", "round": 3}));

    let json = round_trip(&PeerMessage::Release { round: 3, lead_ms: 2000 });
    assert_eq!(json, json!({"type": "release", "round": 3, "lead_ms": 2000}));

    let json = round_trip(&PeerMessage::Ping { id: 1 });
    assert_eq!(json, json!({"type": "ping", "id": 1}));

    let json = round_trip(&PeerMessage::Pong { id: 1 });
    assert_eq!(json, json!({"type": "pong", "id": 1}));
}

#[test]
fn f1_peer_messages_parse_from_hand_written_json() {
    assert!(matches!(
        parse_peer(r#"{"type":"release","round":2,"lead_ms":2000}"#),
        PeerMessage::Release { round: 2, lead_ms: 2000 }
    ));
    assert!(matches!(
        parse_peer(r#"{"type":"ping","id":9,"extra":"ignored"}"#),
        PeerMessage::Ping { id: 9 }
    ));
    assert!(matches!(parse_peer(r#"{"type":"pong","id":9}"#), PeerMessage::Pong { id: 9 }));
    assert!(matches!(
        parse_peer(r#"{"type":"start_ready","round":5}"#),
        PeerMessage::StartReady { round: 5 }
    ));
}

#[test]
fn f1_unknown_sync_fields_do_not_break_parsing() {
    // A future peer sending a field we do not know must still be read.
    assert!(matches!(
        parse_peer(r#"{"type":"release","round":1,"lead_ms":2000,"future":true}"#),
        PeerMessage::Release { round: 1, lead_ms: 2000 }
    ));
}
