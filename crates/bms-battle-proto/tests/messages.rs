//! A1 (proto): every message type round-trips through JSON, `LayoutNote` and `JudgeEvent` are
//! arrays, and an unknown `type` or unknown field does not fail. docs/battle.md 3.1, 3.3, 5, 6.3.

use bms_battle_proto::{
    ChartInfo, JudgeEvent, LayoutNote, LinkCommand, LinkEvent, PeerMessage, PlayResult, PlayStart,
    RelayRequest, RelayResponse, Tick, layout_hash,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::fmt::Debug;

const SEED_48: u64 = (1 << 48) - 3;

fn chart() -> ChartInfo {
    ChartInfo {
        sha256: "ab".repeat(32),
        md5: "cd".repeat(16),
        title: "Title".to_string(),
        subtitle: "Sub".to_string(),
        artist: "Artist".to_string(),
        key_mode: "7k".to_string(),
        level: Some(12),
    }
}

fn notes() -> Vec<LayoutNote> {
    vec![
        LayoutNote { id: 0, time_us: 1_000_000, lane: 1, kind: 0, end_time_us: 0 },
        LayoutNote { id: 1, time_us: 1_500_000, lane: 2, kind: 1, end_time_us: 1_900_000 },
    ]
}

fn play_start(play_id: u64) -> PlayStart {
    PlayStart {
        play_id,
        chart: chart(),
        total_notes: 2,
        arrange: "random".to_string(),
        arrange_2p: "off".to_string(),
        double_option: "off".to_string(),
        seed: SEED_48,
        armed: true,
        ln_policy: "ln".to_string(),
        rule_mode: "normal".to_string(),
        gauge: "normal".to_string(),
        end_time_us: 2_000_000,
        lane_count: 8,
        scratch_lanes: vec![0],
        layout_hash: layout_hash(&notes()),
        lane_hash: None,
        time_offset_us: None,
        mirror: false,
        lr2_seed: None,
        notes: notes(),
    }
}

fn judge(seq: u64, code: u8, advances: bool, note_id: Option<u32>) -> JudgeEvent {
    JudgeEvent {
        seq,
        time_us: 1_000_000 + seq as i64,
        lane: 1,
        judge: code,
        side: 1,
        delta_us: -3,
        advances,
        note_id,
    }
}

fn tick(play_id: u64) -> Tick {
    Tick {
        play_id,
        time_us: 1_234_567,
        ex: 9,
        combo: 4,
        max_combo: 6,
        past_notes: 5,
        gauge: 61.5,
        keys: 0b1000_0001,
        gauge_type: Some("hard".to_string()),
    }
}

fn result(play_id: u64) -> PlayResult {
    PlayResult {
        play_id,
        ex: 300,
        max_combo: 120,
        bp: 3,
        counts: [100, 50, 20, 2, 1, 0],
        clear: 5,
        gauge: 80.25,
        score_rate: 91.5,
    }
}

/// Round trip through a JSON string; checks equality and returns the parsed JSON.
fn round_trip<T>(value: &T) -> Value
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let text = serde_json::to_string(value).expect("serialize");
    let back: T = serde_json::from_str(&text).expect("deserialize");
    assert_eq!(&back, value, "round trip changed the value; json = {text}");
    serde_json::from_str(&text).expect("parse as Value")
}

#[test]
fn link_event_types_round_trip() {
    let cases: Vec<(LinkEvent, &str)> = vec![
        (
            LinkEvent::Hello {
                protocol: 1,
                app: "bmz-player".to_string(),
                version: "0.5.3".to_string(),
                caps: vec!["start_hold".to_string()],
                player_name: None,
                engine: None,
            },
            "hello",
        ),
        (LinkEvent::Scene { scene: "select".to_string() }, "scene"),
        (LinkEvent::Select { chart: Some(chart()) }, "select"),
        (LinkEvent::Select { chart: None }, "select"),
        (
            LinkEvent::ChartStatus { request_id: 7, sha256: "ab".repeat(32), available: false },
            "chart_status",
        ),
        (
            LinkEvent::StartResult { request_id: 7, ok: false, error: Some("busy".to_string()) },
            "start_result",
        ),
        (LinkEvent::StartResult { request_id: 8, ok: true, error: None }, "start_result"),
        (LinkEvent::PlayStart(play_start(3)), "play_start"),
        (
            LinkEvent::Judges {
                play_id: 3,
                events: vec![judge(1, 0, true, Some(0)), judge(2, 5, false, None)],
            },
            "judges",
        ),
        (LinkEvent::Tick(tick(3)), "tick"),
        (LinkEvent::PlayEnd { play_id: 3, reason: "aborted".to_string() }, "play_end"),
        (LinkEvent::Result(result(3)), "result"),
    ];
    for (event, ty) in cases {
        let json = round_trip(&event);
        assert_eq!(json["type"], ty, "wrong type tag for {event:?}");
    }
}

#[test]
fn link_event_judges_are_arrays() {
    let json = round_trip(&LinkEvent::Judges {
        play_id: 3,
        events: vec![judge(1, 0, true, Some(0)), judge(2, 5, false, None)],
    });
    let events = json["events"].as_array().expect("events is an array");
    assert_eq!(events.len(), 2);
    for event in events {
        assert!(event.is_array(), "JudgeEvent must be an array, got {event}");
        assert_eq!(event.as_array().map(Vec::len), Some(8));
    }
    assert_eq!(events[1][7], Value::Null, "absent note_id is null");
}

#[test]
fn link_command_types_round_trip() {
    let cases: Vec<(LinkCommand, &str)> = vec![
        (
            LinkCommand::Hello {
                protocol: 1,
                app: "bmz-battle".to_string(),
                version: "0.1.0".to_string(),
            },
            "hello",
        ),
        (
            LinkCommand::Arm {
                seed: SEED_48,
                bms_random_seed: u64::MAX,
                arrange: None,
                mirror: false,
                opponent: None,
                lr2_seed: None,
            },
            "arm",
        ),
        (
            LinkCommand::Arm {
                seed: 1,
                bms_random_seed: 2,
                arrange: Some("mirror".to_string()),
                mirror: false,
                opponent: None,
                lr2_seed: None,
            },
            "arm",
        ),
        (LinkCommand::Disarm, "disarm"),
        (
            LinkCommand::QueryChart { request_id: 11, sha256: "ef".repeat(32), md5: None },
            "query_chart",
        ),
        (
            LinkCommand::StartChart {
                request_id: 12,
                sha256: "ef".repeat(32),
                md5: None,
                hold: true,
            },
            "start_chart",
        ),
        (LinkCommand::ReleaseStart { lead_ms: 2000 }, "release_start"),
        (
            LinkCommand::OpponentBegin {
                name: "peer".to_string(),
                total_notes: 600,
                self_name: None,
            },
            "opponent_begin",
        ),
        (
            LinkCommand::OpponentJudges { start_index: 4, codes: vec![0, 1, 2, 3, 4], seat: None },
            "opponent_judges",
        ),
        (LinkCommand::OpponentEnd, "opponent_end"),
    ];
    for (command, ty) in cases {
        let json = round_trip(&command);
        assert_eq!(json["type"], ty, "wrong type tag for {command:?}");
    }
}

#[test]
fn relay_request_and_response_round_trip() {
    let requests: Vec<(RelayRequest, &str)> = vec![
        (
            RelayRequest::Create {
                protocol: 1,
                name: "alice".to_string(),
                capacity: None,
                client: None,
            },
            "create",
        ),
        (
            RelayRequest::Join {
                protocol: 1,
                room: "ABC234".to_string(),
                name: "bob".to_string(),
                arena: false,
                client: None,
            },
            "join",
        ),
        (
            RelayRequest::Relay {
                data: json!({"type": "tick", "nested": [1, {"a": null}]}),
                to: None,
            },
            "relay",
        ),
        (RelayRequest::Leave, "leave"),
    ];
    for (request, ty) in requests {
        let json = round_trip(&request);
        assert_eq!(json["type"], ty);
    }

    let responses: Vec<(RelayResponse, &str)> = vec![
        (
            RelayResponse::Created { room: "ABC234".to_string(), capacity: None, you: None },
            "created",
        ),
        (
            RelayResponse::Joined {
                room: "ABC234".to_string(),
                peer_name: "alice".to_string(),
                capacity: None,
                you: None,
                members: Vec::new(),
            },
            "joined",
        ),
        (RelayResponse::PeerJoined { name: "bob".to_string() }, "peer_joined"),
        (RelayResponse::PeerLeft, "peer_left"),
        (RelayResponse::Peer { data: json!({"type": "ready", "round": 2}), from: None }, "peer"),
        (RelayResponse::Error { code: "room_full".to_string() }, "error"),
    ];
    for (response, ty) in responses {
        let json = round_trip(&response);
        assert_eq!(json["type"], ty);
    }
}

#[test]
fn peer_message_types_round_trip() {
    let cases: Vec<(PeerMessage, &str)> = vec![
        (
            PeerMessage::Hello {
                build: None,
                session: None,
                protocol: 1,
                version: "0.1.0".to_string(),
                name: "a".to_string(),
                caps: vec!["sync_start".to_string()],
                engine: None,
                app: None,
            },
            "hello",
        ),
        (
            PeerMessage::Settings {
                arrange: Some("random".to_string()),
                pick: "alternate".to_string(),
                rounds: 3,
            },
            "settings",
        ),
        (PeerMessage::Settings { arrange: None, pick: "host".to_string(), rounds: 0 }, "settings"),
        (PeerMessage::Candidate { chart: Some(chart()) }, "candidate"),
        (PeerMessage::Candidate { chart: None }, "candidate"),
        (PeerMessage::Propose { round: 2, chart: chart() }, "propose"),
        (PeerMessage::Cancel { round: 2 }, "cancel"),
        (PeerMessage::Have { round: 2, available: true }, "have"),
        (PeerMessage::Ready { round: 2, ready: false }, "ready"),
        (
            PeerMessage::Go {
                round: 2,
                seed: SEED_48,
                bms_random_seed: 99,
                delay_ms: 3000,
                players: None,
            },
            "go",
        ),
        (PeerMessage::PlayStart { round: 2, start: play_start(5) }, "play_start"),
        (
            PeerMessage::Judges { round: 2, play_id: 5, events: vec![judge(1, 1, true, Some(1))] },
            "judges",
        ),
        (PeerMessage::Tick { round: 2, tick: tick(5) }, "tick"),
        (PeerMessage::PlayEnd { round: 2, play_id: 5, reason: "finished".to_string() }, "play_end"),
        (PeerMessage::Result { round: 2, result: result(5) }, "result"),
        (PeerMessage::StartReady { round: 2 }, "start_ready"),
        (PeerMessage::Release { round: 2, lead_ms: 2000 }, "release"),
        (PeerMessage::Ping { id: 3 }, "ping"),
        (PeerMessage::Pong { id: 3 }, "pong"),
    ];
    for (message, ty) in cases {
        let json = round_trip(&message);
        assert_eq!(json["type"], ty, "wrong type tag for {message:?}");
    }
}

#[test]
fn peer_play_start_tick_and_result_are_flat() {
    // docs/battle.md 6.3: `play_start` / `tick` / `result` carry the fields of the payload
    // at the same level as `round`.
    let json = round_trip(&PeerMessage::PlayStart { round: 2, start: play_start(5) });
    assert_eq!(json["round"], 2);
    assert_eq!(json["play_id"], 5);
    assert!(json["notes"].is_array());
    assert!(json.get("start").is_none(), "payload must be flattened");

    let json = round_trip(&PeerMessage::Tick { round: 2, tick: tick(5) });
    assert_eq!(json["round"], 2);
    assert_eq!(json["time_us"], 1_234_567);
    assert!(json.get("tick").is_none());

    let json = round_trip(&PeerMessage::Result { round: 2, result: result(5) });
    assert_eq!(json["round"], 2);
    assert_eq!(json["ex"], 300);
    assert!(json.get("result").is_none());
}

#[test]
fn layout_note_is_array() {
    let json = serde_json::to_value(notes()[1]).expect("serialize");
    assert_eq!(json, json!([1, 1_500_000, 2, 1, 1_900_000]));
}

#[test]
fn judge_event_is_array_with_null_note_id() {
    let json = serde_json::to_value(judge(7, 0, true, None)).expect("serialize");
    assert_eq!(json, json!([7, 1_000_007, 1, 0, 1, -3, true, null]));
    let json = serde_json::to_value(judge(7, 0, true, Some(9))).expect("serialize");
    assert_eq!(json[7], json!(9));
}

#[test]
fn layout_note_and_judge_event_parse_from_arrays() {
    let note: LayoutNote = serde_json::from_str("[5, 100, 3, 0, 0]").expect("note array");
    assert_eq!(note, LayoutNote { id: 5, time_us: 100, lane: 3, kind: 0, end_time_us: 0 });

    let event: JudgeEvent =
        serde_json::from_str("[1, 2, 3, 4, 1, -5, false, 9]").expect("judge array");
    assert_eq!(
        event,
        JudgeEvent {
            seq: 1,
            time_us: 2,
            lane: 3,
            judge: 4,
            side: 1,
            delta_us: -5,
            advances: false,
            note_id: Some(9),
        }
    );

    let event: JudgeEvent =
        serde_json::from_str("[1, 2, 3, 4, 1, -5, true, null]").expect("judge array");
    assert_eq!(event.note_id, None);
}

#[test]
fn unknown_type_is_tolerated_in_every_tagged_enum() {
    let text = r#"{"type":"from_the_future","x":[1,2],"y":{"z":true}}"#;
    assert!(matches!(serde_json::from_str::<LinkEvent>(text), Ok(LinkEvent::Unknown)));
    assert!(matches!(serde_json::from_str::<LinkCommand>(text), Ok(LinkCommand::Unknown)));
    assert!(matches!(serde_json::from_str::<RelayRequest>(text), Ok(RelayRequest::Unknown)));
    assert!(matches!(serde_json::from_str::<RelayResponse>(text), Ok(RelayResponse::Unknown)));
    assert!(matches!(serde_json::from_str::<PeerMessage>(text), Ok(PeerMessage::Unknown)));
}

#[test]
fn unknown_fields_are_ignored() {
    let scene: LinkEvent =
        serde_json::from_str(r#"{"type":"scene","scene":"play","future":{"a":1}}"#)
            .expect("extra field");
    assert_eq!(scene, LinkEvent::Scene { scene: "play".to_string() });

    let hello: LinkCommand = serde_json::from_str(
        r#"{"type":"hello","protocol":1,"app":"bmz-battle","version":"x","extra":true}"#,
    )
    .expect("extra field");
    assert!(matches!(hello, LinkCommand::Hello { protocol: 1, .. }));

    let disarm: LinkCommand =
        serde_json::from_str(r#"{"type":"disarm","extra":1}"#).expect("extra field");
    assert_eq!(disarm, LinkCommand::Disarm);

    let error: RelayResponse =
        serde_json::from_str(r#"{"type":"error","code":"room_full","extra":1}"#)
            .expect("extra field");
    assert_eq!(error, RelayResponse::Error { code: "room_full".to_string() });

    let leave: RelayRequest =
        serde_json::from_str(r#"{"type":"leave","extra":1}"#).expect("extra field");
    assert_eq!(leave, RelayRequest::Leave);

    let cancel: PeerMessage =
        serde_json::from_str(r#"{"type":"cancel","round":2,"extra":0}"#).expect("extra field");
    assert_eq!(cancel, PeerMessage::Cancel { round: 2 });

    let judges: LinkEvent = serde_json::from_str(
        r#"{"type":"judges","play_id":3,"events":[[1,2,3,0,0,0,true,null]],"extra":1}"#,
    )
    .expect("extra field");
    assert!(matches!(judges, LinkEvent::Judges { play_id: 3, ref events } if events.len() == 1));
}

#[test]
fn tick_gauge_type_is_written_when_set_and_omitted_when_unset() {
    // docs/battle.md 13.1: `Tick.gauge_type` is the selected gauge type, spelled like `PlayStart.gauge`.
    let json = round_trip(&LinkEvent::Tick(tick(3)));
    assert_eq!(json["gauge_type"], "hard");

    let mut unset = tick(3);
    unset.gauge_type = None;
    let event = LinkEvent::Tick(unset);
    let json = round_trip(&event);
    assert!(json.get("gauge_type").is_none(), "None must be omitted: {json}");

    // A tick sent by a peer without the key still parses, with `gauge_type` = None.
    let old = r#"{"type":"tick","play_id":3,"time_us":1,"ex":2,"combo":3,"max_combo":4,"past_notes":5,"gauge":6.0,"keys":7}"#;
    assert_eq!(serde_json::from_str::<LinkEvent>(old).expect("old tick"), {
        let mut expected = tick(3);
        expected.time_us = 1;
        expected.ex = 2;
        expected.combo = 3;
        expected.max_combo = 4;
        expected.past_notes = 5;
        expected.gauge = 6.0;
        expected.keys = 7;
        expected.gauge_type = None;
        LinkEvent::Tick(expected)
    });
}
