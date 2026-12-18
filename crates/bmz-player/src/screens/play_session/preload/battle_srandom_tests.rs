//! T10-T14 (docs/battle.md 23.8): the battle S-RANDOM of a Battle Link `arm` that has an
//! `lr2_seed` and `arrange: "s-random"` (23.5).
//!
//! The expected lanes come from the reference implementation of `bms-battle-proto` and the LR2
//! random sequence, fed with the objects of the test's own event list (not with what the play
//! session read), so the conversion of a chart into groups is checked too. Test names start with
//! `battle_srandom_`.

use super::*;
use crate::battle_link::{ArmedBattleSeed, apply_armed_seed, play_is_armed, play_lr2_seed};
use crate::screens::play_start::{
    PlayStartOptions, apply_arrange_override, play_session_options_from_start,
};
use crate::storage::replay::ReplayFile;
use bms_battle_proto::battle_srandom::{SrItem, SrKind, battle_srandom, mirror_lane};
use bms_battle_proto::lr2_random::Lr2Mt19937;
use bmz_core::ids::NoteId;
use std::collections::BTreeMap;
use std::path::Path;

const SEED: u32 = 2179;

// ---------------------------------------------------------------------------
// The test chart: events of 7K / 5K with long notes and mines.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Tap,
    /// A long note of this many 16th positions.
    Ln(u32),
    Mine,
}

/// One object: `pos` is `measure * 16 + slot` (measure from 1, 16 slots), `key` is 1..=keys.
#[derive(Debug, Clone, Copy)]
struct Ev {
    pos: u32,
    key: u8,
    kind: Kind,
}

const fn ev(measure: u32, slot: u32, key: u8, kind: Kind) -> Ev {
    Ev { pos: measure * 16 + slot, key, kind }
}

/// The BMS channel of a key (1..=7) for taps, long notes and mines.
fn channel(kind: Kind, key: u8) -> String {
    let digit = match key {
        1..=5 => key,
        6 => 8,
        7 => 9,
        _ => panic!("key {key}"),
    };
    let prefix = match kind {
        Kind::Tap => '1',
        Kind::Ln(_) => '5',
        Kind::Mine => 'D',
    };
    format!("{prefix}{digit}")
}

/// A BMS file (BPM 120, `#WAV01` missing) with the events and a scratch note. `extra` is
/// appended as it is.
fn bms_text(events: &[Ev], seven_keys: bool, extra: &str) -> String {
    let mut text =
        String::from("#PLAYER 1\n#TITLE battle s-random\n#BPM 120\n#WAV01 missing.wav\n");
    let mut channels: BTreeMap<(u32, String), [bool; 16]> = BTreeMap::new();
    let mut put = |pos: u32, name: String| {
        let (measure, slot) = (pos / 16, (pos % 16) as usize);
        channels.entry((measure, name)).or_insert([false; 16])[slot] = true;
    };
    for event in events {
        let name = channel(event.kind, event.key);
        put(event.pos, name.clone());
        if let Kind::Ln(len) = event.kind {
            put(event.pos + len, name);
        }
    }
    // The scratch, so that the chart has the scratch lane. A 7K chart uses keys 6 and 7 in its
    // events, a 5K chart does not.
    put(16, "16".to_string());
    assert_eq!(
        seven_keys,
        events.iter().any(|event| event.key >= 6),
        "the key mode of the chart follows the keys of its events"
    );
    for ((measure, name), slots) in channels {
        let body: String = slots.iter().map(|on| if *on { "01" } else { "00" }).collect();
        text.push_str(&format!("#{measure:03}{name}:{body}\n"));
    }
    text.push_str(extra);
    text
}

/// A 7K chart with chords, long notes (one ends where other objects are, one ends alone), mines
/// inside a long note, mine-only positions and a full chord.
fn events_7k() -> Vec<Ev> {
    use Kind::{Ln, Mine, Tap};
    vec![
        ev(1, 0, 1, Tap),
        ev(1, 0, 3, Tap),
        ev(1, 2, 5, Tap),
        ev(1, 2, 2, Mine),
        // Key 4 holds from slot 4 to slot 10; slot 10 also has a note and a mine.
        ev(1, 4, 4, Ln(6)),
        ev(1, 5, 1, Tap),
        ev(1, 5, 7, Tap),
        ev(1, 8, 4, Mine),
        ev(1, 8, 2, Tap),
        ev(1, 10, 6, Tap),
        ev(1, 10, 1, Mine),
        // Key 7 holds from slot 12 to measure 2, slot 4, which has no other object.
        ev(1, 12, 7, Ln(8)),
        ev(1, 14, 1, Tap),
        ev(1, 14, 2, Tap),
        ev(1, 14, 3, Tap),
        ev(1, 14, 4, Tap),
        ev(1, 14, 5, Tap),
        ev(1, 14, 6, Tap),
        ev(2, 0, 7, Mine),
        ev(2, 0, 3, Tap),
        ev(2, 6, 7, Tap),
        ev(2, 8, 1, Mine),
        ev(2, 8, 5, Mine),
        ev(2, 10, 4, Tap),
        ev(2, 10, 4, Mine),
        ev(3, 0, 1, Tap),
        ev(3, 0, 2, Tap),
        ev(3, 0, 3, Tap),
        ev(3, 0, 4, Tap),
        ev(3, 0, 5, Tap),
        ev(3, 0, 6, Tap),
        ev(3, 0, 7, Tap),
        ev(3, 4, 2, Ln(4)),
        ev(3, 4, 6, Tap),
        ev(3, 9, 2, Tap),
        ev(3, 8, 5, Ln(5)),
        ev(3, 9, 3, Mine),
        ev(3, 13, 4, Tap),
    ]
}

fn events_5k() -> Vec<Ev> {
    use Kind::{Ln, Mine, Tap};
    vec![
        ev(1, 0, 1, Tap),
        ev(1, 0, 2, Tap),
        ev(1, 2, 3, Ln(4)),
        ev(1, 3, 5, Tap),
        ev(1, 4, 1, Mine),
        ev(1, 6, 3, Mine),
        ev(1, 6, 4, Tap),
        ev(1, 8, 1, Tap),
        ev(1, 8, 2, Tap),
        ev(1, 8, 5, Tap),
        ev(1, 12, 1, Ln(6)),
        ev(1, 14, 5, Tap),
        ev(2, 0, 2, Tap),
        ev(2, 2, 3, Tap),
        ev(2, 2, 4, Tap),
        ev(2, 3, 1, Tap),
        ev(2, 4, 5, Mine),
    ]
}

/// Deterministic extra events of both kinds, to cover more positions.
fn events_dense(keys: u8, measures: u32) -> Vec<Ev> {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |n: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % n
    };
    let mut events = Vec::new();
    // The last position a long note holds on each key, as `measure * 16 + slot`.
    let mut busy = vec![0u32; usize::from(keys) + 1];
    for pos in 16..16 * (measures + 1) {
        for key in 1..=keys {
            if busy[usize::from(key)] >= pos {
                if next(10) == 0 {
                    events.push(Ev { pos, key, kind: Kind::Mine });
                }
                continue;
            }
            match next(100) {
                0..=21 => events.push(Ev { pos, key, kind: Kind::Tap }),
                22..=28 if pos + 7 < 16 * (measures + 1) => {
                    let len = 1 + next(6) as u32;
                    busy[usize::from(key)] = pos + len;
                    events.push(Ev { pos, key, kind: Kind::Ln(len) });
                }
                29..=33 => events.push(Ev { pos, key, kind: Kind::Mine }),
                _ => {}
            }
        }
    }
    events
}

/// The destinations of `events` by the reference implementation with `rng`, in event order.
fn expected_destinations(events: &[Ev], keys: u8, rng: &mut Lr2Mt19937) -> Vec<u8> {
    let mut positions: Vec<u32> = events.iter().map(|e| e.pos).collect();
    positions.extend(events.iter().filter_map(|e| match e.kind {
        Kind::Ln(len) => Some(e.pos + len),
        _ => None,
    }));
    positions.sort_unstable();
    positions.dedup();
    let group_of = |pos: u32| positions.binary_search(&pos).expect("a position");
    let mut groups: Vec<Vec<SrItem>> = vec![Vec::new(); positions.len()];
    let mut slot = Vec::new();
    for event in events {
        let group = group_of(event.pos);
        let kind = match event.kind {
            Kind::Tap => SrKind::Single,
            Kind::Mine => SrKind::Mine,
            Kind::Ln(len) => SrKind::Ln { end: group_of(event.pos + len) },
        };
        slot.push((group, groups[group].len()));
        groups[group].push(SrItem { lane: event.key, kind });
    }
    let out = battle_srandom(&groups, keys, |n| rng.get_rand(n));
    slot.into_iter().map(|(group, item)| out[group][item]).collect()
}

// ---------------------------------------------------------------------------
// Running the play session's transform.
// ---------------------------------------------------------------------------

fn import_of(text: &str, options: &PlaySessionOptions) -> ImportResult {
    bmz_chart::import::import_chart_bytes_with_random_source(
        Path::new("battle.bms"),
        text.as_bytes(),
        bms_random_source_for_chart(options),
        false,
    )
    .unwrap()
}

fn transformed(text: &str, options: &PlaySessionOptions) -> TransformedPlayChart {
    transform_chart_import(import_of(text, options), options).unwrap()
}

/// What an `arm` with `lr2_seed` and `arrange: "s-random"` makes of the play options.
fn battle_options(seed: u32, side_mirror: bool) -> PlaySessionOptions {
    PlaySessionOptions {
        arrange: ArrangeOption::SRandom,
        lr2_seed: Some(seed),
        s_random_scheme: SRandomScheme::BattleLr2V1,
        arrange_seed: Some(4242),
        side_mirror,
        ..Default::default()
    }
}

fn normal_options(seed: u32) -> PlaySessionOptions {
    PlaySessionOptions {
        arrange: ArrangeOption::Normal,
        lr2_seed: Some(seed),
        arrange_seed: Some(4242),
        ..Default::default()
    }
}

fn lanes_by_id(chart: &PlayableChart) -> BTreeMap<u32, usize> {
    let mut lanes = BTreeMap::new();
    for (lane, notes) in chart.lane_notes.iter().enumerate() {
        for note in notes {
            lanes.insert(note.id.0, lane);
        }
    }
    lanes
}

/// The note id of every event: the key lanes of the unarranged chart, without long note ends,
/// in position order, matched with the events of the same key.
fn event_ids(normal: &PlayableChart, events: &[Ev], keys: u8) -> Vec<NoteId> {
    let mut ids = vec![NoteId(u32::MAX); events.len()];
    for key in 1..=keys {
        let lane = Lane::ALL[usize::from(key)];
        let mut notes: Vec<&NoteEvent> = normal
            .notes_for_lane(lane)
            .iter()
            .filter(|note| {
                matches!(note.kind, NoteKind::Tap | NoteKind::LongStart | NoteKind::Mine)
            })
            .collect();
        // A note and a mine of one tick: the note first, in both lists.
        let is_mine = |kind: NoteKind| kind == NoteKind::Mine;
        notes.sort_by_key(|note| (note.tick, is_mine(note.kind), note.id));
        let mut mine: Vec<usize> = (0..events.len()).filter(|&i| events[i].key == key).collect();
        mine.sort_by_key(|&i| (events[i].pos, events[i].kind == Kind::Mine));
        assert_eq!(notes.len(), mine.len(), "key {key}: notes of the chart and events");
        for (note, &index) in notes.iter().zip(&mine) {
            let kind_matches = matches!(
                (note.kind, events[index].kind),
                (NoteKind::Tap, Kind::Tap)
                    | (NoteKind::LongStart, Kind::Ln(_))
                    | (NoteKind::Mine, Kind::Mine)
            );
            assert!(kind_matches, "key {key}: {:?} against {:?}", note.kind, events[index]);
            ids[index] = note.id;
        }
    }
    ids
}

fn lane_of_key(key: u8) -> usize {
    usize::from(key)
}

/// Checks `played` (a chart arranged by the battle S-RANDOM, mirrored or not) against the
/// reference implementation for `events`.
fn assert_matches_reference(text: &str, events: &[Ev], keys: u8, seed: u32, mirror: bool) {
    let normal = transformed(text, &normal_options(seed));
    let ids = event_ids(&normal.chart, events, keys);
    let mut rng = Lr2Mt19937::new(seed);
    let expected = expected_destinations(events, keys, &mut rng);
    let played = transformed(text, &battle_options(seed, mirror));
    let lanes = lanes_by_id(&played.chart);
    let before_lanes = lanes_by_id(&normal.chart);
    assert_eq!(lanes.len(), before_lanes.len(), "no note is lost");
    for ((event, id), &destination) in events.iter().zip(&ids).zip(&expected) {
        let destination = if mirror { mirror_lane(destination, keys) } else { destination };
        assert_eq!(
            lanes[&id.0],
            lane_of_key(destination),
            "{event:?} (note {}): mirror {mirror}, seed {seed}",
            id.0
        );
    }
    // A long note's end follows its head, and the pair's lane is the head's.
    for pair in &played.chart.long_notes {
        assert_eq!(lanes[&pair.end_note_id.0], lanes[&pair.start_note_id.0], "{pair:?}");
        assert_eq!(pair.lane.index(), lanes[&pair.start_note_id.0]);
    }
    // The scratch and everything outside the key lanes stay.
    for (id, lane) in &lanes {
        let before = before_lanes[id];
        if !(1..=usize::from(keys)).contains(&before) {
            assert_eq!(*lane, before, "note {id} is not a key note");
        }
    }
    assert_eq!(played.applied_arrange.arrange, ArrangeOption::SRandom);
    assert_eq!(played.applied_arrange.s_random_scheme, SRandomScheme::BattleLr2V1);
    assert_eq!(played.applied_arrange.lr2_seed, Some(seed));
    assert!(played.applied_arrange.pattern.is_none());
}

// ---------------------------------------------------------------------------
// T10: the layout equals the reference implementation.
// ---------------------------------------------------------------------------

#[test]
fn battle_srandom_t10_7k_with_long_notes_and_mines_matches_the_reference_implementation() {
    let events = events_7k();
    let text = bms_text(&events, true, "");
    for seed in [SEED, 391, 1, 32766, 12345] {
        assert_matches_reference(&text, &events, 7, seed, false);
    }
}

#[test]
fn battle_srandom_t10_5k_with_long_notes_and_mines_matches_the_reference_implementation() {
    let events = events_5k();
    let text = bms_text(&events, false, "");
    for seed in [SEED, 777, 32766] {
        assert_matches_reference(&text, &events, 5, seed, false);
    }
}

#[test]
fn battle_srandom_t10_a_dense_7k_and_5k_chart_match_the_reference_implementation() {
    let seven = events_dense(7, 12);
    assert!(seven.iter().any(|e| matches!(e.kind, Kind::Ln(_))));
    assert!(seven.iter().any(|e| e.kind == Kind::Mine));
    assert_matches_reference(&bms_text(&seven, true, ""), &seven, 7, SEED, false);
    let five = events_dense(5, 12);
    assert_matches_reference(&bms_text(&five, false, ""), &five, 5, 391, false);
}

/// Branches of `#RANDOM` that put an LN and a mine in; the first two measures hold the draw.
const RANDOM_BLOCK: &str = "\
#RANDOM 3
#IF 1
#00911:01000000
#00951:01000100
#01013:00010000
#ENDIF
#IF 2
#00912:01000000
#00952:00000101
#010D3:0100000000000000
#ENDIF
#IF 3
#00914:00010001
#01055:01000100
#01018:0000000100000000
#ENDIF
#ENDRANDOM
";

#[test]
fn battle_srandom_t10_a_chart_with_random_continues_the_sequence_after_the_branches() {
    let events = events_7k();
    let text = bms_text(&events, true, RANDOM_BLOCK);
    for seed in [SEED, 391, 12345, 777] {
        let options = battle_options(seed, false);
        let import = import_of(&text, &options);
        let mut rng = import.lr2_random_state.clone().expect("the LR2 sequence after #RANDOM");
        let fresh = Lr2Mt19937::new(seed);
        assert_ne!(
            format!("{rng:?}"),
            format!("{fresh:?}"),
            "the branches consumed random numbers (seed {seed})"
        );
        // The objects of the chart as the importer chose the branches: the unarranged chart.
        let normal = transformed(&text, &normal_options(seed));
        let (groups, ids) = groups_of_chart(&normal.chart, 7);
        let destinations = battle_srandom(&groups, 7, |n| rng.get_rand(n));
        let played = transformed(&text, &options);
        let lanes = lanes_by_id(&played.chart);
        for (group, items) in destinations.iter().enumerate() {
            for (item, &destination) in items.iter().enumerate() {
                assert_eq!(
                    lanes[&ids[group][item].0],
                    lane_of_key(destination),
                    "seed {seed}: group {group} item {item}"
                );
            }
        }
        // The `#RANDOM` decisions are recorded for a replay.
        assert_eq!(played.applied_arrange.lr2_seed, Some(seed));
        assert!(!played.applied_arrange.bms_random_choices.is_empty());
    }
}

#[test]
fn battle_srandom_t10_the_random_branches_change_the_layout_a_fresh_sequence_would_give() {
    // Without the `#RANDOM` draws the sequence would start fresh: the layout would differ for
    // at least one seed, so the test above is not blind to continuing the sequence.
    let events = events_7k();
    let text = bms_text(&events, true, RANDOM_BLOCK);
    let mut differs = false;
    for seed in [SEED, 391, 12345, 777] {
        let normal = transformed(&text, &normal_options(seed));
        let (groups, ids) = groups_of_chart(&normal.chart, 7);
        let mut fresh = Lr2Mt19937::new(seed);
        let from_fresh = battle_srandom(&groups, 7, |n| fresh.get_rand(n));
        let played = lanes_by_id(&transformed(&text, &battle_options(seed, false)).chart);
        differs |= from_fresh.iter().enumerate().any(|(group, items)| {
            items
                .iter()
                .enumerate()
                .any(|(item, &lane)| played[&ids[group][item].0] != lane_of_key(lane))
        });
    }
    assert!(differs);
}

/// The groups of the key lanes of an unarranged `chart` (objects of one tick, the end of a long
/// note as a position) and the note ids in the same shape.
fn groups_of_chart(chart: &PlayableChart, keys: u8) -> (Vec<Vec<SrItem>>, Vec<Vec<NoteId>>) {
    use std::collections::BTreeSet;
    let ends: BTreeMap<NoteId, bmz_core::time::ChartTick> =
        chart.long_notes.iter().map(|pair| (pair.start_note_id, pair.end_tick)).collect();
    let mut ticks: BTreeSet<bmz_core::time::ChartTick> = BTreeSet::new();
    let mut notes: Vec<&NoteEvent> = Vec::new();
    for key in 1..=keys {
        for note in chart.notes_for_lane(Lane::ALL[usize::from(key)]) {
            match note.kind {
                NoteKind::Tap | NoteKind::Mine => {
                    ticks.insert(note.tick);
                    notes.push(note);
                }
                NoteKind::LongStart => {
                    ticks.insert(note.tick);
                    ticks.insert(ends[&note.id]);
                    notes.push(note);
                }
                _ => {}
            }
        }
    }
    notes.sort_by_key(|note| (note.tick, note.lane.index(), note.id));
    let ticks: Vec<_> = ticks.into_iter().collect();
    let group_of = |tick| ticks.binary_search(&tick).expect("a tick");
    let mut groups = vec![Vec::new(); ticks.len()];
    let mut ids = vec![Vec::new(); ticks.len()];
    for note in notes {
        let group = group_of(note.tick);
        let kind = match note.kind {
            NoteKind::Tap => SrKind::Single,
            NoteKind::Mine => SrKind::Mine,
            _ => SrKind::Ln { end: group_of(ends[&note.id]) },
        };
        groups[group].push(SrItem { lane: note.lane.index() as u8, kind });
        ids[group].push(note.id);
    }
    (groups, ids)
}

// ---------------------------------------------------------------------------
// T11: the side mirror.
// ---------------------------------------------------------------------------

#[test]
fn battle_srandom_t11_a_mirror_reflects_the_layout_of_t10_for_7k_and_5k() {
    let events = events_7k();
    let text = bms_text(&events, true, "");
    for seed in [SEED, 391] {
        assert_matches_reference(&text, &events, 7, seed, true);
    }
    let events = events_5k();
    let text = bms_text(&events, false, "");
    assert_matches_reference(&text, &events, 5, SEED, true);
    // And against the unmirrored play of the same chart, note by note.
    let events = events_7k();
    let text = bms_text(&events, true, "");
    let plain = lanes_by_id(&transformed(&text, &battle_options(SEED, false)).chart);
    let mirrored_play = transformed(&text, &battle_options(SEED, true));
    let mirrored = lanes_by_id(&mirrored_play.chart);
    for (id, lane) in &plain {
        let want = if (1..=7).contains(lane) { 8 - lane } else { *lane };
        assert_eq!(mirrored[id], want, "note {id}");
    }
    assert!(plain.iter().any(|(id, lane)| mirrored[id] != *lane));
    // The mirror cannot be written back as an option and seed: it is recorded as applied after.
    let mirror = mirrored_play.applied_arrange.side_mirror.expect("a mirror");
    assert!(!mirror.reproducible);
    assert!(mirrored_play.applied_arrange.mirrored_after_arrange());
}

// ---------------------------------------------------------------------------
// T12: `armed`, `arrange` and the 9K fallback.
// ---------------------------------------------------------------------------

fn armed(seed: u32, arrange: ArrangeOption) -> ArmedBattleSeed {
    ArmedBattleSeed {
        seed: 0x0000_1234_5678,
        bms_random_seed: 99,
        arrange: Some(arrange),
        mirror: false,
        opponent: None,
        lr2_seed: Some(seed),
    }
}

/// The session options of a play started after `arm`.
fn options_after_arm(armed: &ArmedBattleSeed) -> PlaySessionOptions {
    let mut start = PlayStartOptions::default();
    apply_armed_seed(&mut start, armed);
    play_session_options_from_start(&Default::default(), start)
}

#[test]
fn battle_srandom_t12_an_arm_with_s_random_and_an_lr2_seed_asks_for_the_battle_scheme() {
    let options = options_after_arm(&armed(SEED, ArrangeOption::SRandom));
    assert_eq!(options.arrange, ArrangeOption::SRandom);
    assert_eq!(options.lr2_seed, Some(SEED));
    assert_eq!(options.s_random_scheme, SRandomScheme::BattleLr2V1);
    // Other arrangements, an arm without an LR2 seed, and "each own" keep the default scheme.
    let default = SRandomScheme::default();
    let other = options_after_arm(&armed(SEED, ArrangeOption::Random));
    assert_eq!(other.s_random_scheme, default);
    let mut seed_arm = armed(SEED, ArrangeOption::SRandom);
    seed_arm.lr2_seed = None;
    assert_eq!(options_after_arm(&seed_arm).s_random_scheme, default);
    let mut own = armed(SEED, ArrangeOption::SRandom);
    own.arrange = None;
    assert_eq!(options_after_arm(&own).s_random_scheme, default);
}

#[test]
fn battle_srandom_t12_a_7k_and_5k_play_is_armed_with_arrange_s_random() {
    for (events, seven) in [(events_7k(), true), (events_5k(), false)] {
        let text = bms_text(&events, seven, "");
        let arm = armed(SEED, ArrangeOption::SRandom);
        let options = options_after_arm(&arm);
        let play = transformed(&text, &options);
        assert!(
            play_is_armed(&arm, &play.applied_arrange, play.applied_arrange.seed, None),
            "armed: {:?}",
            play.applied_arrange
        );
        assert_eq!(play.applied_arrange.arrange, ArrangeOption::SRandom);
        assert_eq!(crate::battle_link::arrange_to_cli(play.applied_arrange.arrange), "s-random");
        assert_eq!(play_lr2_seed(Some(&arm), &play.applied_arrange), Some(SEED));
        assert_eq!(play.applied_arrange.s_random_scheme, SRandomScheme::BattleLr2V1);
    }
}

#[test]
fn battle_srandom_t12_a_9k_play_keeps_the_bmz_s_random_and_is_not_armed() {
    let events = events_7k();
    let text = bms_text(&events, true, "");
    let arm = armed(SEED, ArrangeOption::SRandom);
    let options = options_after_arm(&arm);
    let mut import = import_of(&text, &options);
    import.chart.metadata.key_mode = KeyMode::K9;
    let play = transform_chart_import(import, &options).unwrap();
    assert_eq!(play.applied_arrange.arrange, ArrangeOption::SRandom);
    assert_eq!(play.applied_arrange.s_random_scheme, SRandomScheme::default());
    assert!(!play_is_armed(&arm, &play.applied_arrange, play.applied_arrange.seed, None));
}

#[test]
fn battle_srandom_t12_conversion_and_battle_play_fall_back_and_are_not_armed() {
    let events = events_7k();
    let text = bms_text(&events, true, "");
    let arm = armed(SEED, ArrangeOption::SRandom);
    let mut converted = options_after_arm(&arm);
    converted.key_mode_conversion = KeyModeConversionConfig::SevenToSix;
    let play = transformed(&text, &converted);
    assert_eq!(play.applied_arrange.s_random_scheme, SRandomScheme::default());
    assert!(!play_is_armed(&arm, &play.applied_arrange, play.applied_arrange.seed, None));
    let mut battle = options_after_arm(&arm);
    battle.double_option = DoubleOption::Battle;
    let play = transformed(&text, &battle);
    assert_eq!(play.applied_arrange.s_random_scheme, SRandomScheme::default());
    assert!(!play_is_armed(&arm, &play.applied_arrange, play.applied_arrange.seed, None));
}

#[test]
fn battle_srandom_t12_the_ordinary_s_random_is_not_changed_by_the_battle_code() {
    // No battle scheme: BMZ's own S-RANDOM, with or without an LR2 seed of a rival copy.
    let events = events_7k();
    let text = bms_text(&events, true, "");
    let ordinary = PlaySessionOptions {
        arrange: ArrangeOption::SRandom,
        arrange_seed: Some(4242),
        ..Default::default()
    };
    let play = transformed(&text, &ordinary);
    assert_eq!(play.applied_arrange.s_random_scheme, SRandomScheme::default());
    let with_seed = PlaySessionOptions { lr2_seed: Some(SEED), ..ordinary.clone() };
    let play_with_seed = transformed(&text, &with_seed);
    assert_eq!(play_with_seed.applied_arrange.s_random_scheme, SRandomScheme::default());
    // The lanes are the same for both: the seed of the LR2 sequence is not used by this S-RANDOM.
    assert_eq!(lanes_by_id(&play.chart), lanes_by_id(&play_with_seed.chart));
}

// ---------------------------------------------------------------------------
// T13: replay and retry.
// ---------------------------------------------------------------------------

/// The replay the play would store (`store_play_result`), through its text form.
fn stored_replay(applied: &AppliedArrange) -> ReplayFile {
    let replay = ReplayFile::new(
        [0; 32],
        0,
        None,
        applied.arrange,
        applied.seed,
        applied.pattern.clone(),
        Vec::new(),
    )
    .with_s_random_schemes(applied.s_random_scheme, applied.s_random_scheme_2p)
    .with_side_mirror(applied.mirrored_after_arrange());
    let mut replay = replay;
    replay.lr2_seed = applied.lr2_seed;
    let text = toml::to_string_pretty(&replay).unwrap();
    crate::storage::replay::parse_replay(&text).unwrap()
}

/// The options a replay play gets (`app/play_flow/replay.rs`).
fn replay_options(replay: &ReplayFile) -> PlaySessionOptions {
    PlaySessionOptions {
        arrange: replay.arrange_option(),
        arrange_2p: replay.arrange_2p_option(),
        arrange_seed: replay.arrange_seed,
        arrange_seed_2p: replay.arrange_seed_2p,
        legacy_arrange_seed: replay.uses_legacy_seed_scheme(),
        s_random_scheme: replay.effective_s_random_scheme().unwrap(),
        s_random_scheme_2p: Some(replay.effective_s_random_scheme_2p().unwrap()),
        h_random_threshold_ms: replay.h_random_threshold_ms,
        lr2_seed: replay.lr2_seed,
        side_mirror: replay.side_mirror,
        bms_random_choices: replay.bms_random_choices.clone(),
        bms_switch_choices: replay.bms_switch_choices.clone(),
        arrange_pattern: replay.lane_shuffle_pattern.clone(),
        ..Default::default()
    }
}

#[test]
fn battle_srandom_t13_a_replay_of_the_battle_s_random_reproduces_the_layout() {
    let events = events_7k();
    for (text, label) in [
        (bms_text(&events, true, ""), "plain"),
        (bms_text(&events, true, RANDOM_BLOCK), "with #RANDOM"),
    ] {
        for mirror in [false, true] {
            let played = transformed(&text, &battle_options(SEED, mirror));
            let replay = stored_replay(&played.applied_arrange);
            assert_eq!(replay.s_random_scheme, "battle_lr2_v1");
            assert_eq!(replay.arrange_option(), ArrangeOption::SRandom);
            assert_eq!(replay.lr2_seed, Some(SEED));
            assert_eq!(replay.side_mirror, mirror, "the mirror mark of a per-note layout");
            let again = transformed(&text, &replay_options(&replay));
            assert_eq!(
                lanes_by_id(&again.chart),
                lanes_by_id(&played.chart),
                "{label}, mirror {mirror}"
            );
            assert_eq!(again.applied_arrange.s_random_scheme, SRandomScheme::BattleLr2V1);
        }
    }
}

#[test]
fn battle_srandom_t13_a_retry_with_the_same_arrangement_reproduces_the_layout() {
    let events = events_7k();
    for text in [bms_text(&events, true, ""), bms_text(&events, true, RANDOM_BLOCK)] {
        for mirror in [false, true] {
            let first = transformed(&text, &battle_options(SEED, mirror));
            // The retry copies the applied arrangement and keeps the battle's flag, as the app
            // does (`result_retry_same_arrange_options`).
            let mut start = PlayStartOptions { side_mirror: mirror, ..Default::default() };
            apply_arrange_override(&mut start, &first.applied_arrange);
            let options = play_session_options_from_start(&Default::default(), start);
            assert!(options.reuse_applied_arrangement);
            let retry = transformed(&text, &options);
            assert_eq!(lanes_by_id(&retry.chart), lanes_by_id(&first.chart), "mirror {mirror}");
            assert_eq!(retry.applied_arrange.s_random_scheme, SRandomScheme::BattleLr2V1);
        }
    }
}

#[test]
fn battle_srandom_t13_an_unknown_scheme_name_is_refused_not_played_differently() {
    // What a version before this change does with the replay: it does not know the name, so
    // the replay does not load. Here: a name that is not a scheme is refused the same way.
    let mut replay = stored_replay(
        &transformed(&bms_text(&events_7k(), true, ""), &battle_options(SEED, false))
            .applied_arrange,
    );
    replay.s_random_scheme = "battle_lr2_v999".to_string();
    let text = toml::to_string_pretty(&replay).unwrap();
    assert!(crate::storage::replay::parse_replay(&text).is_err());
}

// ---------------------------------------------------------------------------
// T14: the opponent's chart (2P side).
// ---------------------------------------------------------------------------

use crate::screens::play_session::{BattleOpponentOptions, preload_play_session_for_chart};
use crate::storage::library_db::LibraryDatabase;
use crate::storage::migration::{LIBRARY_MIGRATIONS, run_migrations};

fn library_with_text(text: &str) -> (tempfile::TempDir, LibraryDatabase, i64) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("battle.bms");
    std::fs::write(&path, text).unwrap();
    let mut library = LibraryDatabase::open(Path::new(":memory:")).unwrap();
    run_migrations(library.conn_mut(), LIBRARY_MIGRATIONS).unwrap();
    let chart_id = crate::storage::import::import_chart_file(&mut library, &path, None, None, 0)
        .unwrap()
        .chart_id;
    (dir, library, chart_id)
}

fn opponent(arrange: ArrangeOption, seed: u32, side_mirror: bool) -> BattleOpponentOptions {
    BattleOpponentOptions {
        replay_player: None,
        replay_judge_rate_percent: 100,
        gauge: None,
        arrange,
        arrange_2p: ArrangeOption::Normal,
        double_option: DoubleOption::Off,
        arrange_seed: Some(777),
        arrange_seed_2p: None,
        legacy_arrange_seed: false,
        packed_seed: None,
        lr2_seed: Some(seed),
        bms_random_choices: None,
        bms_switch_choices: None,
        arrange_pattern: None,
        s_random_scheme: SRandomScheme::BattleLr2V1,
        s_random_scheme_2p: None,
        h_random_threshold_ms: None,
        side_mirror,
    }
}

#[test]
fn battle_srandom_t14_the_opponent_chart_is_laid_out_the_same_way_and_follows_its_mirror() {
    let events = events_7k();
    for (text, label) in [
        (bms_text(&events, true, ""), "plain"),
        // A chart with `#RANDOM`: the opponent's import resolves it on its own, and the sequence
        // that follows is the same one (docs/battle.md 23.7).
        (bms_text(&events, true, RANDOM_BLOCK), "with #RANDOM"),
    ] {
        let (_dir, library, chart_id) = library_with_text(&text);
        let own_play = transformed(&text, &battle_options(SEED, false));
        let own = lanes_by_id(&own_play.chart);
        for opponent_mirror in [false, true] {
            // Own chart: RANDOM-less normal; the opponent plays S-RANDOM of the same LR2 seed.
            let mut options = battle_options(SEED, false);
            options.battle_opponent = Some(opponent(ArrangeOption::SRandom, SEED, opponent_mirror));
            options.remote_battle_opponent = true;
            let preloaded =
                preload_play_session_for_chart(&library, chart_id, options, 1.0).unwrap();
            let remote = lanes_by_id(preloaded.opponent_chart.as_ref().expect("opponent chart"));
            assert_eq!(remote.len(), own.len(), "{label}");
            for (id, lane) in &own {
                let want = if opponent_mirror && (1..=7).contains(lane) { 8 - lane } else { *lane };
                assert_eq!(
                    remote[id], want,
                    "{label}: opponent mirror {opponent_mirror}, note {id}"
                );
            }
        }
    }
}

#[test]
fn battle_srandom_t14_an_opponent_that_plays_another_option_is_built_from_that_option() {
    let events = events_7k();
    let text = bms_text(&events, true, "");
    let (_dir, library, chart_id) = library_with_text(&text);
    let mut options = battle_options(SEED, false);
    options.arrange = ArrangeOption::Random;
    options.s_random_scheme = SRandomScheme::default();
    options.battle_opponent = Some(opponent(ArrangeOption::SRandom, SEED, false));
    options.remote_battle_opponent = true;
    let preloaded = preload_play_session_for_chart(&library, chart_id, options, 1.0).unwrap();
    let remote = lanes_by_id(preloaded.opponent_chart.as_ref().expect("opponent chart"));
    let battle = lanes_by_id(&transformed(&text, &battle_options(SEED, false)).chart);
    assert_eq!(remote, battle, "the opponent's S-RANDOM is the battle S-RANDOM of the same seed");
}
