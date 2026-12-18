//! P8 (docs/battle-openlr2.md 11.5): BMZ's battle S-RANDOM (docs/battle.md 23) against the lanes
//! that OpenLR2-Battle reported for the same chart, `lr2_seed` and mirror.
//!
//! The fixtures in `tests/fixtures/openlr2-srandom` are the three charts (7K, 5K and a 7K chart
//! with `#RANDOM`, all with long notes and mines) and the reference JSON written by the
//! OpenLR2-Battle side; the JSON is kept as it was written. Each case runs the same path as a
//! play after `arm { lr2_seed, arrange: "s-random", mirror }`: the import with the LR2 random
//! source (the `#RANDOM` branches first), then the arrangement of the play, and builds the notes
//! that `play_start` reports (`battle_link::layout_notes`). They are compared with OpenLR2's
//! `notes` one by one, like the N9 test (`openlr2_arm_tests`).
//!
//! Lane numbers are the same in both programs: 0 = 1P scratch, 1..K = keys. Times are in
//! microseconds from the chart start. Both sides list the notes by `(time_us, lane)`, and the
//! notes are compared position by position in that order (the charts have chords).
//! The test fails when the fixture is missing; there is no skip.

use super::*;
use bms_battle_proto::{LayoutNote, lane_hash};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const REFERENCE_FILE: &str = "openlr2-srandom-reference.json";
const CASE_COUNT: usize = 16;

#[derive(Deserialize)]
struct Reference {
    cases: Vec<ReferenceCase>,
}

#[derive(Deserialize)]
struct ReferenceCase {
    chart: String,
    chart_sha256: String,
    armed: bool,
    lr2_seed: u32,
    arrange: String,
    mirror: bool,
    total_notes: usize,
    lane_hash: String,
    notes: Vec<ReferenceNote>,
}

#[derive(Deserialize)]
struct ReferenceNote {
    lane: u8,
    kind: u8,
    time_us: i64,
    end_time_us: i64,
}

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/openlr2-srandom")
}

fn reference() -> Reference {
    let path = fixture_dir().join(REFERENCE_FILE);
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|error| panic!("fixture {} is missing: {error}", path.display()));
    serde_json::from_slice(&bytes).unwrap()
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

/// The notes BMZ reports in `play_start` for this chart after the `arm` of the case.
fn bmz_play_start_notes(case: &ReferenceCase) -> Vec<LayoutNote> {
    let path = fixture_dir().join(&case.chart);
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|error| panic!("fixture {} is missing: {error}", path.display()));
    let options = PlaySessionOptions {
        arrange: ArrangeOption::SRandom,
        lr2_seed: Some(case.lr2_seed),
        s_random_scheme: SRandomScheme::BattleLr2V1,
        side_mirror: case.mirror,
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
    assert_eq!(reference.cases.len(), CASE_COUNT, "reference case count");
    let case = &reference.cases[index];
    assert_eq!(case.arrange, "s-random", "case {index}");
    assert!(case.armed, "case {index} was not armed on the OpenLR2 side");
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
    assert!(
        expected
            .windows(2)
            .all(|pair| (pair[0].time_us, pair[0].lane) <= (pair[1].time_us, pair[1].lane)),
        "the reference notes are in (time, lane) order"
    );

    for (position, (bmz_note, openlr2_note)) in bmz.iter().zip(&expected).enumerate() {
        assert_eq!(
            (bmz_note.time_us, bmz_note.lane, bmz_note.kind, bmz_note.end_time_us),
            (openlr2_note.time_us, openlr2_note.lane, openlr2_note.kind, openlr2_note.end_time_us),
            "{} s-random seed {} mirror {}: note {position} (time order)",
            case.chart,
            case.lr2_seed,
            case.mirror,
        );
    }
    // The reference's own hash must agree with its notes, so the fixture is consistent.
    assert_eq!(lane_hash(&expected), case.lane_hash, "reference lane_hash");
    assert_eq!(crate::battle_link::notes_lane_hash(&bmz), case.lane_hash, "lane_hash");
}

macro_rules! openlr2_srandom_case {
    ($name:ident, $index:expr) => {
        #[test]
        fn $name() {
            assert_case_matches_openlr2($index);
        }
    };
}

openlr2_srandom_case!(p8_openlr2_srnd7_seed2179_lanes_match, 0);
openlr2_srandom_case!(p8_openlr2_srnd7_seed391_lanes_match, 1);
openlr2_srandom_case!(p8_openlr2_srnd7_seed12345_lanes_match, 2);
openlr2_srandom_case!(p8_openlr2_srnd7_seed32766_lanes_match, 3);
openlr2_srandom_case!(p8_openlr2_srnd5_seed2179_lanes_match, 4);
openlr2_srandom_case!(p8_openlr2_srnd5_seed391_lanes_match, 5);
openlr2_srandom_case!(p8_openlr2_srnd5_seed12345_lanes_match, 6);
openlr2_srandom_case!(p8_openlr2_srnd5_seed32766_lanes_match, 7);
openlr2_srandom_case!(p8_openlr2_srndrand7_seed2179_lanes_match, 8);
openlr2_srandom_case!(p8_openlr2_srndrand7_seed391_lanes_match, 9);
openlr2_srandom_case!(p8_openlr2_srndrand7_seed12345_lanes_match, 10);
openlr2_srandom_case!(p8_openlr2_srndrand7_seed32766_lanes_match, 11);
openlr2_srandom_case!(p8_openlr2_srnd7_mirror_seed2179_lanes_match, 12);
openlr2_srandom_case!(p8_openlr2_srndrand7_mirror_seed391_lanes_match, 13);
openlr2_srandom_case!(p8_openlr2_srnd5_mirror_seed2179_lanes_match, 14);
openlr2_srandom_case!(p8_openlr2_srndrand7_mirror_seed2179_lanes_match, 15);

/// The case indexes above name the chart, seed and mirror they run: check them against the JSON.
#[test]
fn p8_openlr2_reference_has_sixteen_cases_in_the_order_the_tests_expect() {
    let reference = reference();
    assert_eq!(reference.cases.len(), CASE_COUNT);
    let summary: Vec<(&str, u32, bool)> = reference
        .cases
        .iter()
        .map(|case| (case.chart.as_str(), case.lr2_seed, case.mirror))
        .collect();
    let expected = [
        ("srnd7.bms", 2179, false),
        ("srnd7.bms", 391, false),
        ("srnd7.bms", 12345, false),
        ("srnd7.bms", 32766, false),
        ("srnd5.bms", 2179, false),
        ("srnd5.bms", 391, false),
        ("srnd5.bms", 12345, false),
        ("srnd5.bms", 32766, false),
        ("srndrand7.bms", 2179, false),
        ("srndrand7.bms", 391, false),
        ("srndrand7.bms", 12345, false),
        ("srndrand7.bms", 32766, false),
        ("srnd7.bms", 2179, true),
        ("srndrand7.bms", 391, true),
        ("srnd5.bms", 2179, true),
        ("srndrand7.bms", 2179, true),
    ];
    assert_eq!(summary, expected);
    let note_kinds: std::collections::BTreeSet<u8> =
        reference.cases.iter().flat_map(|case| case.notes.iter().map(|note| note.kind)).collect();
    assert_eq!(note_kinds.into_iter().collect::<Vec<_>>(), [0, 1], "taps and long notes");
}
