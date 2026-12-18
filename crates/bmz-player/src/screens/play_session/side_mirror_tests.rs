//! Battle Link side mirror (docs/battle.md 17.6, acceptance M2-M5): the layout that a play gets
//! from `preload_play_session_for_chart` with `side_mirror` is checked against the same play
//! without it. Each note keeps its id; its lane becomes `keys + 1 - lane` (scratch stays).
//! Test names start with `side_mirror_`.

use std::collections::BTreeMap;
use std::path::Path;

use bmz_chart::model::PlayableChart;

use crate::screens::play_session::{
    BattleOpponentOptions, PlaySessionOptions, PreloadedPlaySession, SRandomScheme,
    preload_play_session_for_chart,
};
use crate::screens::play_start::{
    PlayStartOptions, apply_arrange_override, play_session_options_from_start,
};
use crate::select_options::{ArrangeOption, DoubleOption};
use crate::storage::library_db::LibraryDatabase;
use crate::storage::migration::{LIBRARY_MIGRATIONS, run_migrations};
use crate::storage::replay::ReplayFile;

const SEED: i64 = 4242;
const SEED_OPPONENT: i64 = 777;

/// Channels of one-object measures for the 7K (1P) chart: keys 1-5, scratch, keys 6-7.
const CHANNELS_7K: &[&str] = &["11", "12", "13", "14", "15", "16", "18", "19"];
const CHANNELS_5K: &[&str] = &["11", "12", "13", "14", "15", "16"];
const CHANNELS_DP: &[&str] = &[
    "11", "12", "13", "14", "15", "16", "18", "19", "21", "22", "23", "24", "25", "26", "28", "29",
];

/// Every arrangement whose layout a side mirror reflects (docs/battle.md 17.1).
const TEN_RANDOM: [ArrangeOption; 10] = [
    ArrangeOption::Random,
    ArrangeOption::RRandom,
    ArrangeOption::SRandom,
    ArrangeOption::Spiral,
    ArrangeOption::HRandom,
    ArrangeOption::AllScratch,
    ArrangeOption::RandomEx,
    ArrangeOption::SRandomEx,
    ArrangeOption::FRandom,
    ArrangeOption::MFRandom,
];

fn bms_text(player: u8, channels: &[&str]) -> String {
    let mut text = format!("#PLAYER {player}\n#TITLE side mirror\n#BPM 120\n#WAV01 missing.wav\n");
    for measure in 1..=8 {
        for channel in channels {
            text.push_str(&format!("#{measure:03}{channel}:01\n"));
        }
    }
    text
}

/// Imports a chart with the given channels into an in-memory library.
fn library_with_chart(player: u8, channels: &[&str]) -> (tempfile::TempDir, LibraryDatabase, i64) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("side.bms");
    std::fs::write(&path, bms_text(player, channels)).unwrap();
    let mut library = LibraryDatabase::open(Path::new(":memory:")).unwrap();
    run_migrations(library.conn_mut(), LIBRARY_MIGRATIONS).unwrap();
    let chart_id = crate::storage::import::import_chart_file(&mut library, &path, None, None, 0)
        .unwrap()
        .chart_id;
    (dir, library, chart_id)
}

fn preload(
    library: &LibraryDatabase,
    chart_id: i64,
    options: PlaySessionOptions,
) -> PreloadedPlaySession {
    preload_play_session_for_chart(library, chart_id, options, 1.0).unwrap()
}

fn own_options(arrange: ArrangeOption, seed: i64, side_mirror: bool) -> PlaySessionOptions {
    PlaySessionOptions {
        arrange,
        arrange_seed: Some(seed),
        side_mirror,
        ..PlaySessionOptions::default()
    }
}

/// Note id -> lane for every note of the chart.
fn lanes_by_note(chart: &PlayableChart) -> BTreeMap<u32, usize> {
    let mut lanes = BTreeMap::new();
    for (lane, notes) in chart.lane_notes.iter().enumerate() {
        for note in notes {
            lanes.insert(note.id.0, lane);
        }
    }
    lanes
}

/// Asserts that every note keeps its id and its lane is reflected over the `keys` key lanes.
fn assert_side_mirrored(base: &BTreeMap<u32, usize>, mirrored: &BTreeMap<u32, usize>, keys: usize) {
    assert_eq!(base.keys().collect::<Vec<_>>(), mirrored.keys().collect::<Vec<_>>(), "note ids");
    assert!(!base.is_empty(), "the chart has notes");
    for (id, lane) in base {
        let want = if (1..=keys).contains(lane) { keys + 1 - lane } else { *lane };
        assert_eq!(mirrored[id], want, "note {id}: base lane {lane}");
    }
    assert!(
        base.iter().any(|(id, lane)| mirrored[id] != *lane),
        "the mirror must move at least one note, or the check proves nothing"
    );
}

fn assert_same_lanes(expected: &BTreeMap<u32, usize>, actual: &BTreeMap<u32, usize>) {
    assert_eq!(expected, actual);
}

// ---------------------------------------------------------------------------
// M2: `mirror` on a fixed and a per-note arrangement, 7K and 5K.
// ---------------------------------------------------------------------------

#[test]
fn side_mirror_m2_random_7k_lanes_are_reflected_and_ids_kept() {
    let (_dir, library, chart_id) = library_with_chart(1, CHANNELS_7K);
    let base = preload(&library, chart_id, own_options(ArrangeOption::Random, SEED, false));
    let mirrored = preload(&library, chart_id, own_options(ArrangeOption::Random, SEED, true));
    assert_side_mirrored(&lanes_by_note(&base.chart), &lanes_by_note(&mirrored.chart), 7);
}

#[test]
fn side_mirror_m2_s_random_7k_lanes_are_reflected_and_ids_kept() {
    let (_dir, library, chart_id) = library_with_chart(1, CHANNELS_7K);
    let base = preload(&library, chart_id, own_options(ArrangeOption::SRandom, SEED, false));
    let mirrored = preload(&library, chart_id, own_options(ArrangeOption::SRandom, SEED, true));
    assert_side_mirrored(&lanes_by_note(&base.chart), &lanes_by_note(&mirrored.chart), 7);
}

#[test]
fn side_mirror_m2_random_5k_lanes_are_reflected_over_five_keys() {
    let (_dir, library, chart_id) = library_with_chart(1, CHANNELS_5K);
    let base = preload(&library, chart_id, own_options(ArrangeOption::Random, SEED, false));
    let mirrored = preload(&library, chart_id, own_options(ArrangeOption::Random, SEED, true));
    assert_side_mirrored(&lanes_by_note(&base.chart), &lanes_by_note(&mirrored.chart), 5);
}

#[test]
fn side_mirror_m2_s_random_5k_lanes_are_reflected_over_five_keys() {
    let (_dir, library, chart_id) = library_with_chart(1, CHANNELS_5K);
    let base = preload(&library, chart_id, own_options(ArrangeOption::SRandom, SEED, false));
    let mirrored = preload(&library, chart_id, own_options(ArrangeOption::SRandom, SEED, true));
    assert_side_mirrored(&lanes_by_note(&base.chart), &lanes_by_note(&mirrored.chart), 5);
}

// ---------------------------------------------------------------------------
// M3: the mirror follows `side_mirror` whatever the option is; DP is ignored; retry keeps it.
// ---------------------------------------------------------------------------

#[test]
fn side_mirror_m3_normal_option_is_mirrored_when_flagged() {
    let (_dir, library, chart_id) = library_with_chart(1, CHANNELS_7K);
    let base = preload(&library, chart_id, own_options(ArrangeOption::Normal, SEED, false));
    let mirrored = preload(&library, chart_id, own_options(ArrangeOption::Normal, SEED, true));
    assert_side_mirrored(&lanes_by_note(&base.chart), &lanes_by_note(&mirrored.chart), 7);
}

#[test]
fn side_mirror_m3_mirror_option_is_unmirrored_when_flagged() {
    let (_dir, library, chart_id) = library_with_chart(1, CHANNELS_7K);
    let base = preload(&library, chart_id, own_options(ArrangeOption::Mirror, SEED, false));
    let mirrored = preload(&library, chart_id, own_options(ArrangeOption::Mirror, SEED, true));
    // MIRROR is the reflection of NORMAL; with the flag it is reflected again, so it plays
    // the NORMAL lanes.
    let normal = preload(&library, chart_id, own_options(ArrangeOption::Normal, SEED, false));
    assert_side_mirrored(&lanes_by_note(&normal.chart), &lanes_by_note(&base.chart), 7);
    assert_same_lanes(&lanes_by_note(&normal.chart), &lanes_by_note(&mirrored.chart));
}

#[test]
fn side_mirror_m3_double_play_ignores_the_flag() {
    let (_dir, library, chart_id) = library_with_chart(3, CHANNELS_DP);
    let plain = preload(&library, chart_id, own_options(ArrangeOption::Random, SEED, false));
    let flagged = preload(&library, chart_id, own_options(ArrangeOption::Random, SEED, true));
    assert_same_lanes(&lanes_by_note(&plain.chart), &lanes_by_note(&flagged.chart));
    assert!(flagged.applied_arrange.side_mirror.is_none(), "DP plays do not record a mirror");
}

#[test]
fn side_mirror_m3_same_arrange_retry_keeps_the_mirrored_layout() {
    for arrange in [ArrangeOption::Random, ArrangeOption::SRandom] {
        let (_dir, library, chart_id) = library_with_chart(1, CHANNELS_7K);
        let first = preload(&library, chart_id, own_options(arrange, SEED, true));
        // The retry copies the applied arrangement (play_start::apply_arrange_override) and
        // keeps the battle's flag, as the app does.
        let mut start = PlayStartOptions {
            side_mirror: true,
            arrange,
            arrange_seed: Some(SEED),
            ..PlayStartOptions::default()
        };
        apply_arrange_override(&mut start, &first.applied_arrange);
        let retry = preload(
            &library,
            chart_id,
            play_session_options_from_start(&Default::default(), start),
        );
        assert_same_lanes(&lanes_by_note(&first.chart), &lanes_by_note(&retry.chart));
    }
}

// ---------------------------------------------------------------------------
// M4: `opponent` builds the remote chart from its own arrangement and mirror.
// ---------------------------------------------------------------------------

fn opponent(arrange: ArrangeOption, seed: i64, side_mirror: bool) -> BattleOpponentOptions {
    BattleOpponentOptions {
        replay_player: None,
        replay_judge_rate_percent: 100,
        gauge: None,
        arrange,
        arrange_2p: ArrangeOption::Normal,
        double_option: DoubleOption::Off,
        arrange_seed: Some(seed),
        arrange_seed_2p: None,
        legacy_arrange_seed: false,
        packed_seed: None,
        lr2_seed: None,
        bms_random_choices: None,
        bms_switch_choices: None,
        arrange_pattern: None,
        s_random_scheme: SRandomScheme::default(),
        s_random_scheme_2p: None,
        h_random_threshold_ms: None,
        side_mirror,
    }
}

#[test]
fn side_mirror_m4_opponent_s_random_mirrored_is_built_from_its_own_option() {
    let (_dir, library, chart_id) = library_with_chart(1, CHANNELS_7K);
    // Own chart: RANDOM. Opponent: S-RANDOM, with its own mirror (its 2P side).
    let mut options = own_options(ArrangeOption::Random, SEED, false);
    options.battle_opponent = Some(opponent(ArrangeOption::SRandom, SEED_OPPONENT, true));
    let preloaded = preload(&library, chart_id, options);
    let remote = preloaded.opponent_chart.as_ref().expect("opponent chart");

    // Expected: the opponent's S-RANDOM with the same seed, without the mirror, then reflected.
    let plain =
        preload(&library, chart_id, own_options(ArrangeOption::SRandom, SEED_OPPONENT, false));
    assert_side_mirrored(&lanes_by_note(&plain.chart), &lanes_by_note(remote), 7);
    // The own side of the battle chart (its notes are the ids of the opponent's chart) is the
    // own RANDOM, not changed by the opponent's mirror.
    let own = preload(&library, chart_id, own_options(ArrangeOption::Random, SEED, false));
    assert_same_lanes(
        &lanes_by_note(&own.chart),
        &own_side(&lanes_by_note(&preloaded.chart), &lanes_by_note(remote)),
    );
}

#[test]
fn side_mirror_m4_opponent_with_the_same_option_matches_own_layout() {
    let (_dir, library, chart_id) = library_with_chart(1, CHANNELS_7K);
    let mut options = own_options(ArrangeOption::Random, SEED, false);
    options.battle_opponent = Some(opponent(ArrangeOption::Random, SEED, false));
    let preloaded = preload(&library, chart_id, options);
    let remote = preloaded.opponent_chart.as_ref().expect("opponent chart");
    assert_same_lanes(
        &own_side(&lanes_by_note(&preloaded.chart), &lanes_by_note(remote)),
        &lanes_by_note(remote),
    );
}

/// The own notes of a battle chart: the battle display holds the opponent's notes too, with
/// the ids of the opponent's chart, so only the ids the remote chart has are the own side.
fn own_side(battle: &BTreeMap<u32, usize>, remote: &BTreeMap<u32, usize>) -> BTreeMap<u32, usize> {
    battle.iter().filter(|(id, _)| remote.contains_key(id)).map(|(id, lane)| (*id, *lane)).collect()
}

// ---------------------------------------------------------------------------
// M5 (layout part): the 10 arrangements, mirrored, are reproduced from what a replay stores.
// The replay file keeps `arrange`, `arrange_seed` and `side_mirror` (the mirror flag only for
// per-note arrangements, whose seed cannot reproduce it).
// ---------------------------------------------------------------------------

#[test]
fn side_mirror_m5_ten_arrangements_reproduce_from_the_saved_replay_layout() {
    let (_dir, library, chart_id) = library_with_chart(1, CHANNELS_7K);
    for arrange in TEN_RANDOM {
        let base = preload(&library, chart_id, own_options(arrange, SEED, false));
        let played = preload(&library, chart_id, own_options(arrange, SEED, true));
        let mirrored = lanes_by_note(&played.chart);
        assert_side_mirrored(&lanes_by_note(&base.chart), &mirrored, 7);

        // The replay as the play stores it.
        let reproducible =
            played.applied_arrange.side_mirror.is_some_and(|mirror| mirror.reproducible);
        let stored = played.applied_arrange.arrange;
        let (arrange_name, seed, flag) = if reproducible {
            (stored, played.applied_arrange.seed, false)
        } else {
            (arrange, Some(SEED), true)
        };
        let replay = ReplayFile::new([0; 32], 0, None, arrange_name, seed, None, Vec::new())
            .with_side_mirror(flag);
        // The replay playback options (app/play_flow/replay.rs: arrange, seed, side_mirror).
        let options = PlaySessionOptions {
            arrange: replay.arrange_option(),
            arrange_seed: replay.arrange_seed,
            side_mirror: replay.side_mirror,
            ..PlaySessionOptions::default()
        };
        let again = preload(&library, chart_id, options);
        assert_same_lanes(&mirrored, &lanes_by_note(&again.chart));
    }
}
