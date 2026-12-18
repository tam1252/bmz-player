//! docs/battle.md 13.5 G1 (proto): `opponent_result` (bms-battle -> BMZ) carries `clear: u8`
//! (0..=10) and round trips through JSON. A hand-written frame parses to the same value.

use bms_battle_proto::LinkCommand;
use serde_json::{Value, json};

fn wire(command: &LinkCommand) -> Value {
    serde_json::to_value(command).expect("serialize")
}

#[test]
fn g1_opponent_result_round_trips_for_every_lamp() {
    for clear in 0..=10_u8 {
        let command = LinkCommand::OpponentResult { clear, seat: None };
        let text = serde_json::to_string(&command).expect("serialize");
        let back: LinkCommand = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(back, command, "clear {clear}: {text}");
    }
}

#[test]
fn g1_opponent_result_wire_shape_is_type_and_clear() {
    assert_eq!(
        wire(&LinkCommand::OpponentResult { clear: 5, seat: None }),
        json!({"type": "opponent_result", "clear": 5})
    );
    assert_eq!(
        wire(&LinkCommand::OpponentResult { clear: 10, seat: None }),
        json!({"type": "opponent_result", "clear": 10})
    );
}

#[test]
fn g1_opponent_result_parses_a_hand_written_frame() {
    let parsed: LinkCommand =
        serde_json::from_str(r#"{"type":"opponent_result","clear":4}"#).expect("parse");
    assert_eq!(parsed, LinkCommand::OpponentResult { clear: 4, seat: None });
}
