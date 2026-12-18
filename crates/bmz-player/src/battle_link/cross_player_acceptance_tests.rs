//! J2 and J6b (docs/battle.md 16.5), bmz-player side: the `hello` that announces the engine and
//! the capabilities, the `lane_hash` of the layout, and the `time_offset_us` of the chart (the
//! start-note margin). The `play_start` itself is built in `WinitApp` (app/battle_link.rs), which
//! needs a window; these tests reach the same functions it calls (`hello_event_with`,
//! `notes_lane_hash`, `time_offset_us`, `layout_notes`) and check their values.
//! Names start with `battle_link_` so that `cargo test -p bmz-player --locked battle_link` runs them.

use super::*;
use bms_battle_proto::{LinkEvent, PROTOCOL, cap};
use bmz_chart::model::{ChartMetadata, NoteEvent, NoteKind, PlayableChart};
use bmz_chart::start_margin::apply_start_note_margin;
use bmz_core::chart::ChartIdentity;
use bmz_core::ids::NoteId;
use bmz_core::lane::{LANE_COUNT, Lane};
use bmz_core::time::{ChartTick, TimeUs};
use sha2::{Digest, Sha256};

fn note(id: u32, lane: Lane, time_us: i64) -> NoteEvent {
    NoteEvent {
        id: NoteId(id),
        lane,
        kind: NoteKind::Tap,
        tick: ChartTick(0),
        time: TimeUs(time_us),
        sound: None,
        layered_sounds: Vec::new(),
        damage: None,
    }
}

fn playable(notes: Vec<NoteEvent>) -> PlayableChart {
    let total_notes = notes.len() as u32;
    let mut lane_notes: [Vec<NoteEvent>; LANE_COUNT] = std::array::from_fn(|_| Vec::new());
    for note in notes {
        lane_notes[note.lane.index()].push(note);
    }
    PlayableChart {
        identity: ChartIdentity { file_md5: [0; 16], file_sha256: [0; 32] },
        metadata: ChartMetadata::default(),
        lane_notes,
        long_notes: Vec::new(),
        bgm_events: Vec::new(),
        bga_events: Vec::new(),
        timing_events: Vec::new(),
        scroll_events: Vec::new(),
        speed_events: Vec::new(),
        judge_rank_events: Vec::new(),
        bgm_volume_events: Vec::new(),
        key_volume_events: Vec::new(),
        text_events: Vec::new(),
        bga_opacity_events: Vec::new(),
        bga_argb_events: Vec::new(),
        swbga_definitions: Vec::new(),
        bga_keybound_events: Vec::new(),
        bga_asset_by_bmp_key: std::collections::HashMap::new(),
        bar_lines: Vec::new(),
        sounds: Vec::new(),
        bga_assets: Vec::new(),
        total_notes,
        end_time: TimeUs(0),
    }
}

/// Lanes 1, 2, 1, 3 (Key1, Key2, Key1, Key3) in time order; the first note is at 0.5 s, so the
/// chart needs the start margin.
fn early_chart() -> PlayableChart {
    playable(vec![
        note(0, Lane::Key1, 500_000),
        note(1, Lane::Key2, 600_000),
        note(2, Lane::Key1, 1_500_000),
        note(3, Lane::Key3, 2_000_000),
    ])
}

/// The same chart, with its first note at 2 s (no margin needed).
fn late_chart() -> PlayableChart {
    playable(vec![
        note(0, Lane::Key1, 2_000_000),
        note(1, Lane::Key2, 2_100_000),
        note(2, Lane::Key1, 3_000_000),
        note(3, Lane::Key3, 3_500_000),
    ])
}

/// `lane` and `kind` bytes in the order of the time (3.7), hashed by hand.
fn expected_lane_hash(lanes_in_time_order: &[u8]) -> String {
    let mut hasher = Sha256::new();
    for lane in lanes_in_time_order {
        hasher.update([*lane, 0]);
    }
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------------------------
// J2
// ---------------------------------------------------------------------------------------------

#[test]
fn battle_link_hello_announces_the_bmz_engine_and_the_capabilities() {
    // J2: `engine` is "bmz"; `caps` has the five capabilities of 16.2 (not arm_layout).
    let json = serde_json::to_value(hello_event_with(None)).expect("json");
    assert_eq!(json["type"], "hello");
    assert_eq!(json["protocol"], PROTOCOL);
    assert_eq!(json["engine"], "bmz");
    let caps: Vec<&str> =
        json["caps"].as_array().expect("caps").iter().map(|v| v.as_str().unwrap()).collect();
    for wanted in
        [cap::QUERY_CHART, cap::START_CHART, cap::START_HOLD, cap::ARM_SEED, cap::OPPONENT]
    {
        assert!(caps.contains(&wanted), "{wanted} is announced: {caps:?}");
    }
    assert!(!caps.contains(&cap::ARM_LAYOUT), "arm_layout is not announced yet: {caps:?}");
}

#[test]
fn battle_link_hello_player_name_does_not_change_the_engine_or_the_caps() {
    let with = serde_json::to_value(hello_event_with(Some("rian".to_string()))).expect("json");
    let without = serde_json::to_value(hello_event_with(None)).expect("json");
    assert_eq!(with["engine"], without["engine"]);
    assert_eq!(with["caps"], without["caps"]);
    assert!(matches!(hello_event_with(None), LinkEvent::Hello { engine: Some(_), .. }));
}

#[test]
fn battle_link_lane_hash_of_the_layout_matches_lanes_and_kinds_in_time_order() {
    // J2: the value sent as `play_start.lane_hash` is `notes_lane_hash(layout_notes(chart))`.
    let chart = late_chart();
    let notes = layout_notes(&chart, &[false; LANE_COUNT]);
    // Lanes of the notes in time order: Key1, Key2, Key1, Key3 (layout lane = lane index).
    let lanes = [Lane::Key1, Lane::Key2, Lane::Key1, Lane::Key3].map(|lane| lane.index() as u8);
    assert_eq!(notes_lane_hash(&notes), expected_lane_hash(&lanes));
}

#[test]
fn battle_link_lane_hash_does_not_change_when_the_times_move_by_the_margin() {
    // J2 / J6b: the margin moves every time; the lanes and the order do not change, so the lane hash
    // stays the same while the layout hash (which has the times) does not have to.
    let mut shifted = early_chart();
    let margin = apply_start_note_margin(&mut shifted);
    assert!(margin.0 > 0, "the early chart is shifted");
    let late_notes = layout_notes(&late_chart(), &[false; LANE_COUNT]);
    let shifted_notes = layout_notes(&shifted, &[false; LANE_COUNT]);
    assert_eq!(notes_lane_hash(&shifted_notes), notes_lane_hash(&late_notes));
    assert_ne!(notes_layout_hash(&shifted_notes), notes_layout_hash(&late_notes));
}

// ---------------------------------------------------------------------------------------------
// J6b (bmz-player side)
// ---------------------------------------------------------------------------------------------

#[test]
fn battle_link_time_offset_is_the_start_note_margin_of_the_chart() {
    // J6b: `play_start.time_offset_us` equals `metadata.start_note_margin`.
    let mut chart = early_chart();
    let margin = apply_start_note_margin(&mut chart);
    assert_eq!(time_offset_us(&chart), Some(margin.0));
    assert_eq!(chart.metadata.start_note_margin.0, margin.0);
}

#[test]
fn battle_link_time_offset_is_left_out_when_there_is_no_margin() {
    // J6b: 0 is not sent (absent means 0).
    let chart = late_chart();
    assert_eq!(chart.metadata.start_note_margin.0, 0);
    assert_eq!(time_offset_us(&chart), None);
}

#[test]
fn battle_link_shifted_notes_keep_their_times_and_the_times_are_not_normalised_back() {
    // J6b: the notes keep the shifted times (the protocol's times are unchanged from before);
    // only `time_offset_us` tells the margin.
    let mut chart = early_chart();
    let margin = apply_start_note_margin(&mut chart).0;
    let notes = layout_notes(&chart, &[false; LANE_COUNT]);
    let first = notes.iter().map(|n| n.time_us).min().expect("notes");
    assert_eq!(first, 500_000 + margin, "the first note is moved by the margin");
    assert!(first >= 1_000_000, "the margin brings the first note to 1 s");
}
