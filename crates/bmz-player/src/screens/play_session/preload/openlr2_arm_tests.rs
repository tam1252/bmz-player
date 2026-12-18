//! N9 (docs/battle-openlr2.md 9): BMZ's LR2-compatible arrangement against the lanes that
//! OpenLR2-Battle reported for the same chart and `lr2_seed` (docs/battle.md 20.4).
//!
//! The fixtures in `tests/fixtures/openlr2-arm` are the three charts and the reference JSON
//! written by the OpenLR2-Battle side. The JSON is kept as it was written. Each case runs
//! BMZ's import with the LR2 random source, then the arrangement of the play, and builds the
//! notes that `play_start` reports (`battle_link::layout_notes`). They are compared with
//! OpenLR2's `notes` in time order, with the same `lane_hash` and `layout_hash`.
//!
//! Lane numbers are the same in both programs: 0 = 1P scratch, 1..7 = 1P keys 1..7
//! (docs/battle-link-protocol.md 3.6; `bmz_core::Lane` has the same indices). Times are in
//! microseconds from the chart start. Both sides sort by `(time_us, lane)`, and the reference
//! has no two notes with the same time in any case, so the order is never ambiguous.

use super::*;
use bms_battle_proto::{LayoutNote, lane_hash};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const REFERENCE_FILE: &str = "openlr2-arm-reference.json";

#[derive(Deserialize)]
struct Reference {
    cases: Vec<ReferenceCase>,
}

#[derive(Deserialize)]
struct ReferenceCase {
    chart: String,
    chart_sha256: String,
    arm_sent: ArmSent,
    lr2_seed: u32,
    arrange: String,
    total_notes: usize,
    lane_hash: String,
    layout_hash: String,
    notes: Vec<ReferenceNote>,
}

#[derive(Deserialize)]
struct ArmSent {
    arrange: Option<String>,
}

#[derive(Deserialize)]
struct ReferenceNote {
    lane: u8,
    kind: u8,
    time_us: i64,
    end_time_us: i64,
}

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/openlr2-arm")
}

fn reference() -> Reference {
    let bytes = std::fs::read(fixture_dir().join(REFERENCE_FILE)).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn arrange_of(name: &str) -> ArrangeOption {
    match name {
        "off" => ArrangeOption::Normal,
        "mirror" => ArrangeOption::Mirror,
        "random" => ArrangeOption::Random,
        other => panic!("arrange {other} is not compared in N9"),
    }
}

/// The notes OpenLR2 reported, as `LayoutNote`s (the ids are the positions in its order).
fn openlr2_notes(case: &ReferenceCase) -> Vec<LayoutNote> {
    case.notes
        .iter()
        .enumerate()
        .map(|(id, note)| LayoutNote {
            id: id as u32,
            time_us: note.time_us,
            lane: note.lane,
            kind: note.kind,
            end_time_us: note.end_time_us,
        })
        .collect()
}

/// The notes BMZ reports in `play_start` for this chart, arrangement and `lr2_seed`.
fn bmz_play_start_notes(case: &ReferenceCase) -> Vec<LayoutNote> {
    let bytes = std::fs::read(fixture_dir().join(&case.chart)).unwrap();
    let options = PlaySessionOptions {
        arrange: arrange_of(&case.arrange),
        lr2_seed: Some(case.lr2_seed),
        ..Default::default()
    };
    let import = bmz_chart::import::import_chart_bytes_with_random_source(
        Path::new(&case.chart),
        &bytes,
        bms_random_source_for_chart(&options),
        false,
    )
    .unwrap();
    let transformed = transform_chart_import(import, &options).unwrap();
    crate::battle_link::layout_notes(&transformed.chart, &[false; LANE_COUNT])
}

fn assert_case_matches_openlr2(index: usize) {
    let reference = reference();
    let case = &reference.cases[index];
    assert_ne!(
        case.arm_sent.arrange.as_deref(),
        Some("s-random"),
        "S-RANDOM is not compared in N9: the battle S-RANDOM is checked by P8 (openlr2_srandom_tests)"
    );
    let bytes = std::fs::read(fixture_dir().join(&case.chart)).unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(&bytes)),
        case.chart_sha256,
        "fixture {}",
        case.chart
    );

    let expected = openlr2_notes(case);
    let bmz = bmz_play_start_notes(case);
    assert_eq!(expected.len(), case.total_notes, "reference note count");
    assert_eq!(bmz.len(), case.total_notes, "BMZ note count");

    for (position, (bmz_note, openlr2_note)) in bmz.iter().zip(&expected).enumerate() {
        assert_eq!(
            (bmz_note.time_us, bmz_note.lane, bmz_note.kind, bmz_note.end_time_us),
            (openlr2_note.time_us, openlr2_note.lane, openlr2_note.kind, openlr2_note.end_time_us),
            "{} lane {} arrange {} seed {}: note {position} (time order)",
            case.chart,
            case.lr2_seed,
            case.arrange,
            case.lr2_seed,
        );
    }
    // The reference's own hash must agree with its notes, so the fixture is consistent.
    assert_eq!(lane_hash(&expected), case.lane_hash, "reference lane_hash");
    assert_eq!(crate::battle_link::notes_lane_hash(&bmz), case.lane_hash, "lane_hash");
    assert_eq!(crate::battle_link::notes_layout_hash(&bmz), case.layout_hash, "layout_hash");
}

macro_rules! openlr2_arm_case {
    ($(#[$attr:meta])* $name:ident, $index:expr) => {
        $(#[$attr])*
        #[test]
        fn $name() {
            assert_case_matches_openlr2($index);
        }
    };
}

openlr2_arm_case!(n9_openlr2_arm7_random_seed391_lanes_match, 0);
openlr2_arm_case!(n9_openlr2_arm7_random_seed2179_lanes_match, 1);
openlr2_arm_case!(n9_openlr2_arm7_random_seed12345_lanes_match, 2);
openlr2_arm_case!(n9_openlr2_arm7_random_seed32766_lanes_match, 3);
openlr2_arm_case!(n9_openlr2_arm7_off_seed2179_lanes_match, 4);
openlr2_arm_case!(n9_openlr2_arm7_mirror_seed2179_lanes_match, 5);
openlr2_arm_case!(n9_openlr2_arm7_no_arrange_seed2179_lanes_match, 6);
// Case 7 (arm7, seed 2179, arm_sent s-random) is skipped on purpose: see the coverage test.
openlr2_arm_case!(n9_openlr2_arm5_random_seed391_lanes_match, 8);
openlr2_arm_case!(n9_openlr2_arm5_random_seed2179_lanes_match, 9);
openlr2_arm_case!(n9_openlr2_arm5_random_seed777_lanes_match, 10);
openlr2_arm_case!(n9_openlr2_arm5_off_seed2179_lanes_match, 11);
openlr2_arm_case!(n9_openlr2_arm5_mirror_seed2179_lanes_match, 12);
openlr2_arm_case!(n9_openlr2_armrand_random_seed391_lanes_match, 13);
openlr2_arm_case!(n9_openlr2_armrand_random_seed2179_lanes_match, 14);
openlr2_arm_case!(n9_openlr2_armrand_random_seed12345_lanes_match, 15);
openlr2_arm_case!(n9_openlr2_armrand_random_seed32766_lanes_match, 16);
openlr2_arm_case!(n9_openlr2_armrand_off_seed2179_lanes_match, 17);
openlr2_arm_case!(n9_openlr2_armrand_off_seed391_lanes_match, 18);
openlr2_arm_case!(n9_openlr2_armrand_random_seed2179_repeat_lanes_match, 19);

#[test]
fn n9_openlr2_reference_has_twenty_cases_and_only_the_s_random_case_is_skipped() {
    let reference = reference();
    assert_eq!(reference.cases.len(), 20);
    let skipped: Vec<usize> = reference
        .cases
        .iter()
        .enumerate()
        .filter(|(_, case)| case.arm_sent.arrange.as_deref() == Some("s-random"))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(skipped, [7]);
}

/// `table[source key] = destination key` in time order, as LR2 writes its RANDOM table.
fn lr2_table(chart: &PlayableChart) -> Vec<usize> {
    let keys = [Lane::Key1, Lane::Key2, Lane::Key3, Lane::Key4, Lane::Key5, Lane::Key6, Lane::Key7];
    let mut by_time: Vec<(TimeUs, usize)> = keys
        .iter()
        .enumerate()
        .map(|(destination, &lane)| {
            let notes = chart.notes_for_lane(lane);
            assert_eq!(notes.len(), 1, "{lane:?}");
            (notes[0].time, destination + 1)
        })
        .collect();
    by_time.sort();
    by_time.into_iter().map(|(_, destination)| destination).collect()
}

#[test]
fn n9_arm7_seeds_391_and_2179_give_the_openlr2_display_permutations() {
    let bytes = std::fs::read(fixture_dir().join("arm7.bms")).unwrap();
    // LR2's display number: the original key (1..7) in each lane 1..7, from left to right.
    for (seed, display) in [(391, "1234567"), (2179, "1357246")] {
        let options = PlaySessionOptions {
            arrange: ArrangeOption::Random,
            lr2_seed: Some(seed),
            ..Default::default()
        };
        let import = bmz_chart::import::import_chart_bytes_with_random_source(
            Path::new("arm7.bms"),
            &bytes,
            bms_random_source_for_chart(&options),
            false,
        )
        .unwrap();
        let transformed = transform_chart_import(import, &options).unwrap();
        let table = lr2_table(&transformed.chart);
        let mut key_in_lane = [0usize; 7];
        for (source, destination) in table.iter().enumerate() {
            key_in_lane[destination - 1] = source + 1;
        }
        let shown: String = key_in_lane.iter().map(|key| char::from(b'0' + *key as u8)).collect();
        assert_eq!(shown, display, "seed {seed}");
    }
}
