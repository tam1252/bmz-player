//! docs/battle.md 11.6 B1: `opponent_events` は JSON で往復し、各 JudgeEvent の全フィールドを保つ
//! （空POORを含む）。JudgeEvent の配列形式は `[seq, time_us, lane, judge, side, delta_us, advances, note_id]`。

use bms_battle_proto::{JudgeEvent, LinkCommand};
use serde_json::{Value, json};

fn event(seq: u64, judge: u8, advances: bool, note_id: Option<u32>) -> JudgeEvent {
    JudgeEvent { seq, time_us: -42, lane: 6, judge, side: 2, delta_us: 1_234, advances, note_id }
}

#[test]
fn b1_opponent_events_round_trips_through_json() {
    let command = LinkCommand::OpponentEvents {
        events: vec![event(1, 0, true, Some(u32::MAX)), event(2, 5, false, None)],
    };
    let text = serde_json::to_string(&command).expect("serialize");
    let back: LinkCommand = serde_json::from_str(&text).expect("deserialize");
    assert_eq!(back, command);
}

#[test]
fn b1_opponent_events_wire_shape_keeps_every_field_in_order() {
    let command = LinkCommand::OpponentEvents {
        events: vec![event(1, 0, true, Some(u32::MAX)), event(2, 5, false, None)],
    };
    let json: Value = serde_json::to_value(&command).expect("to value");
    assert_eq!(
        json,
        json!({
            "type": "opponent_events",
            "events": [
                [1, -42, 6, 0, 2, 1234, true, 4294967295u64],
                [2, -42, 6, 5, 2, 1234, false, null],
            ]
        })
    );
}

#[test]
fn b1_opponent_events_parses_a_hand_written_frame() {
    let text = r#"{"type":"opponent_events","events":[[7,100,2,3,1,-5,true,12],[8,200,1,5,0,0,false,null]]}"#;
    let parsed: LinkCommand = serde_json::from_str(text).expect("parse");
    assert_eq!(
        parsed,
        LinkCommand::OpponentEvents {
            events: vec![
                JudgeEvent {
                    seq: 7,
                    time_us: 100,
                    lane: 2,
                    judge: 3,
                    side: 1,
                    delta_us: -5,
                    advances: true,
                    note_id: Some(12),
                },
                JudgeEvent {
                    seq: 8,
                    time_us: 200,
                    lane: 1,
                    judge: 5,
                    side: 0,
                    delta_us: 0,
                    advances: false,
                    note_id: None,
                },
            ],
        }
    );
}

#[test]
fn b1_empty_opponent_events_round_trips() {
    let command = LinkCommand::OpponentEvents { events: Vec::new() };
    let json = serde_json::to_value(&command).expect("to value");
    assert_eq!(json, json!({"type": "opponent_events", "events": []}));
    let back: LinkCommand = serde_json::from_value(json).expect("from value");
    assert_eq!(back, command);
}
