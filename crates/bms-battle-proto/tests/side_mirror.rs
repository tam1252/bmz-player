//! M1 (proto): the side-mirror fields round-trip through JSON. `arm.mirror` / `arm.opponent`,
//! `options`, peer `player`, `play_start.mirror`. Old JSON without them still reads, and a false or
//! absent value is not written. docs/battle.md 17.3-17.6.

use bms_battle_proto::{
    ArmOpponent, ChartInfo, LayoutNote, LinkCommand, LinkEvent, PeerMessage, PlayStart, layout_hash,
};
use serde_json::{Value, json};

fn notes() -> Vec<LayoutNote> {
    vec![
        LayoutNote { id: 0, time_us: 1_000_000, lane: 1, kind: 0, end_time_us: 0 },
        LayoutNote { id: 1, time_us: 1_500_000, lane: 7, kind: 0, end_time_us: 0 },
    ]
}

fn play_start(mirror: bool) -> PlayStart {
    PlayStart {
        play_id: 3,
        chart: ChartInfo {
            sha256: "ab".repeat(32),
            md5: "cd".repeat(16),
            title: "T".to_string(),
            subtitle: String::new(),
            artist: String::new(),
            key_mode: "7k".to_string(),
            level: None,
        },
        total_notes: 2,
        arrange: "s-random".to_string(),
        arrange_2p: "off".to_string(),
        double_option: "off".to_string(),
        seed: 42,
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
        mirror,
        lr2_seed: None,
        notes: notes(),
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("serialize")
}

fn from_json<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("deserialize")
}

#[test]
fn arm_mirror_and_opponent_round_trip() {
    let command = LinkCommand::Arm {
        seed: 7,
        bms_random_seed: 8,
        arrange: Some("random".to_string()),
        mirror: true,
        opponent: Some(ArmOpponent { arrange: "s-random".to_string(), mirror: true }),
        lr2_seed: None,
    };
    let value = to_json(&command);
    assert_eq!(value["type"], "arm");
    assert_eq!(value["mirror"], true);
    assert_eq!(value["opponent"], json!({ "arrange": "s-random", "mirror": true }));
    assert_eq!(from_json::<LinkCommand>(value), command);
}

#[test]
fn arm_without_mirror_or_opponent_omits_them() {
    let command = LinkCommand::Arm {
        seed: 7,
        bms_random_seed: 8,
        arrange: None,
        mirror: false,
        opponent: None,
        lr2_seed: None,
    };
    let value = to_json(&command);
    assert!(value.get("mirror").is_none(), "false mirror must not be written: {value}");
    assert!(value.get("opponent").is_none(), "absent opponent must not be written: {value}");
    assert_eq!(from_json::<LinkCommand>(value), command);
}

#[test]
fn old_arm_json_reads_as_unmirrored_without_opponent() {
    let old = json!({ "type": "arm", "seed": 7, "bms_random_seed": 8, "arrange": "random" });
    let command: LinkCommand = from_json(old);
    assert_eq!(
        command,
        LinkCommand::Arm {
            seed: 7,
            bms_random_seed: 8,
            arrange: Some("random".to_string()),
            mirror: false,
            opponent: None,
            lr2_seed: None,
        }
    );
}

#[test]
fn arm_opponent_mirror_defaults_to_false_when_missing() {
    let value = json!({
        "type": "arm", "seed": 1, "bms_random_seed": 2,
        "opponent": { "arrange": "random" }
    });
    let command: LinkCommand = from_json(value);
    match command {
        LinkCommand::Arm { opponent: Some(opponent), mirror, .. } => {
            assert_eq!(opponent, ArmOpponent { arrange: "random".to_string(), mirror: false });
            assert!(!mirror);
        }
        other => panic!("unexpected command: {other:?}"),
    }
}

#[test]
fn options_event_round_trips() {
    let event = LinkEvent::Options { arrange: "s-random".to_string() };
    let value = to_json(&event);
    assert_eq!(value, json!({ "type": "options", "arrange": "s-random" }));
    assert_eq!(from_json::<LinkEvent>(value), event);
}

#[test]
fn peer_player_round_trips_with_and_without_arrange() {
    let with = PeerMessage::Player { side: "2p".to_string(), arrange: Some("random".to_string()) };
    let value = to_json(&with);
    assert_eq!(value, json!({ "type": "player", "side": "2p", "arrange": "random" }));
    assert_eq!(from_json::<PeerMessage>(value), with);

    let unknown = PeerMessage::Player { side: "1p".to_string(), arrange: None };
    let value = to_json(&unknown);
    assert_eq!(value["side"], "1p");
    assert_eq!(from_json::<PeerMessage>(value), unknown);
}

#[test]
fn peer_player_without_arrange_field_reads_as_unknown() {
    let message: PeerMessage = from_json(json!({ "type": "player", "side": "2p" }));
    assert_eq!(message, PeerMessage::Player { side: "2p".to_string(), arrange: None });
}

#[test]
fn play_start_mirror_true_round_trips() {
    let start = play_start(true);
    let value = to_json(&start);
    assert_eq!(value["mirror"], true);
    assert_eq!(value["arrange"], "s-random", "arrange keeps the chosen option's name");
    assert_eq!(from_json::<PlayStart>(value), start);
}

#[test]
fn play_start_mirror_false_is_omitted_and_old_json_reads() {
    let start = play_start(false);
    let value = to_json(&start);
    assert!(value.get("mirror").is_none(), "false mirror must not be written: {value}");
    // A message from an older version has no `mirror` at all.
    let read: PlayStart = from_json(value);
    assert!(!read.mirror);
    assert_eq!(read, start);
}
