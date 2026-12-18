//! docs/battle.md 13.4 D1 (proto): `opponent_gauge` (bms-battle -> BMZ) round trips through JSON
//! including `gauge_type: null`, and a `gauge_type`-less `opponent_gauge` still parses.

use bms_battle_proto::{LinkCommand, LinkEvent, Tick};
use serde_json::{Value, json};

fn wire(command: &LinkCommand) -> Value {
    serde_json::to_value(command).expect("serialize")
}

#[test]
fn opponent_gauge_with_type_round_trips() {
    let command = LinkCommand::OpponentGauge {
        time_us: 12_345_678,
        gauge: 73.5,
        gauge_type: Some("hard".to_string()),
    };
    let text = serde_json::to_string(&command).expect("serialize");
    let back: LinkCommand = serde_json::from_str(&text).expect("deserialize");
    assert_eq!(back, command);
    assert_eq!(
        wire(&command),
        json!({"type": "opponent_gauge", "time_us": 12_345_678, "gauge": 73.5, "gauge_type": "hard"})
    );
}

#[test]
fn opponent_gauge_with_null_type_round_trips_and_keeps_the_key() {
    // Spec 13.1 lists `gauge_type: Option<String>`; the wire shape of `opponent_gauge` keeps the key as null.
    let command = LinkCommand::OpponentGauge { time_us: -1, gauge: 0.0, gauge_type: None };
    let text = serde_json::to_string(&command).expect("serialize");
    let back: LinkCommand = serde_json::from_str(&text).expect("deserialize");
    assert_eq!(back, command);
    assert_eq!(
        wire(&command),
        json!({"type": "opponent_gauge", "time_us": -1, "gauge": 0.0, "gauge_type": null})
    );
}

#[test]
fn opponent_gauge_without_type_key_parses_as_none() {
    let text = r#"{"type":"opponent_gauge","time_us":1000,"gauge":42.0}"#;
    let parsed: LinkCommand = serde_json::from_str(text).expect("deserialize");
    assert_eq!(parsed, LinkCommand::OpponentGauge { time_us: 1000, gauge: 42.0, gauge_type: None });
}

#[test]
fn opponent_gauge_passes_extreme_values_through_unchanged() {
    // The proto crate does not validate; NaN / negative / above-max handling is the gameplay side's job (13.1).
    let command = LinkCommand::OpponentGauge {
        time_us: i64::MIN,
        gauge: 1000.5,
        gauge_type: Some("groove".to_string()),
    };
    let back: LinkCommand =
        serde_json::from_str(&serde_json::to_string(&command).unwrap()).unwrap();
    assert_eq!(back, command);
}

#[test]
fn tick_event_gauge_type_round_trips_with_and_without_value() {
    let base = Tick {
        play_id: 9,
        time_us: 500,
        ex: 1,
        combo: 2,
        max_combo: 3,
        past_notes: 4,
        gauge: 5.0,
        keys: 0,
        gauge_type: None,
    };
    for gauge_type in [None, Some("easy".to_string())] {
        let event = LinkEvent::Tick(Tick { gauge_type: gauge_type.clone(), ..base.clone() });
        let text = serde_json::to_string(&event).expect("serialize");
        assert_eq!(text.contains("gauge_type"), gauge_type.is_some(), "json = {text}");
        let back: LinkEvent = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(back, event);
    }
}
