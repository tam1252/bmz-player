//! T2-T5 (proto, docs/battle.md 23.8): the reference implementation of the battle S-RANDOM
//! (`battle_srandom`) and the data file `tests/data/battle_srandom_v1.json` that the
//! OpenLR2-Battle side reads.
//!
//! The data file is made by `data_document()` below from the case list in this file, the LR2
//! sequence of `bms_battle_proto::lr2_random` and the reference implementation. Run
//! `UPDATE_BATTLE_SRANDOM_DATA=1 cargo test -p bms-battle-proto --test battle_srandom` to write
//! it again; the plain test only checks that the file equals what the code makes.
//!
//! Schema of the file:
//!
//! ```text
//! { "format": "battle_srandom_v1", "description": "...",
//!   "cases": [ { "name": str, "keys": 5|7, "lr2_seed": 1..=32766,
//!                "groups": [ [ item, ... ], ... ],      // positions in ascending order
//!                "rand_args": [int, ...],                // every GetRand argument, in order
//!                "destinations": [ [lane, ...], ... ],   // same shape as groups
//!                "destinations_mirrored": [ [lane, ...], ... ] // keys + 1 - destination
//!              }, ... ] }
//! item = { "lane": 1..=keys, "kind": "single" }
//!      | { "lane": 1..=keys, "kind": "ln", "end": group index }
//!      | { "lane": 1..=keys, "kind": "mine" }
//! ```
//!
//! Random numbers: `SRand(lr2_seed)`, then `GetRand(n)` with the arguments of `rand_args` in
//! order (the sequence of a chart without `#RANDOM`).

use bms_battle_proto::battle_srandom::{SrItem, SrKind, battle_srandom, mirror_lane};
use bms_battle_proto::lr2_random::Lr2Mt19937;
use serde_json::{Value, json};
use std::path::PathBuf;

fn single(lane: u8) -> SrItem {
    SrItem { lane, kind: SrKind::Single }
}

fn ln(lane: u8, end: usize) -> SrItem {
    SrItem { lane, kind: SrKind::Ln { end } }
}

fn mine(lane: u8) -> SrItem {
    SrItem { lane, kind: SrKind::Mine }
}

/// Runs the reference implementation with a scripted sequence and records every argument.
fn run_scripted(groups: &[Vec<SrItem>], keys: u8, script: &[i64]) -> (Vec<Vec<u8>>, Vec<i64>) {
    let mut args = Vec::new();
    let mut next = script.iter();
    let out = battle_srandom(groups, keys, |n| {
        args.push(n);
        *next.next().expect("the script has a value for every call")
    });
    (out, args)
}

// ---------------------------------------------------------------------------
// T2: objects of one position, held long notes.
// ---------------------------------------------------------------------------

#[test]
fn t2_objects_of_one_position_go_to_different_lanes_and_one_lane_stays_together() {
    // Two notes and a mine of three lanes, and a second note on the lane of the first.
    let groups = vec![vec![single(1), single(2), mine(3), single(1)]];
    for seed in 1..=200 {
        let mut rng = Lr2Mt19937::new(seed);
        let out = battle_srandom(&groups, 7, |n| rng.get_rand(n));
        let dest = &out[0];
        assert_eq!(dest[0], dest[3], "the objects of one lane move together (seed {seed})");
        let mut lanes = vec![dest[0], dest[1], dest[2]];
        lanes.sort_unstable();
        lanes.dedup();
        assert_eq!(lanes.len(), 3, "different lanes go to different lanes (seed {seed})");
        assert!(dest.iter().all(|lane| (1..=7).contains(lane)));
    }
}

#[test]
fn t2_a_held_long_note_keeps_its_lane_until_its_end_position_inclusive() {
    // K = 2. Group 0: a long note on lane 1 that ends at group 1. Group 1 (the end position):
    // a note on lane 2. Group 2 (after the end): a note on lane 2 again.
    let groups = vec![vec![ln(1, 1)], vec![single(2)], vec![single(2)]];
    // The long note takes F[0] = lane 1; at group 2 both lanes are free and index 0 is lane 1.
    let (out, args) = run_scripted(&groups, 2, &[0, 0, 0]);
    assert_eq!(out, vec![vec![1], vec![2], vec![1]]);
    // The note of group 1 has one free lane only (lane 1 is held through the end position).
    assert_eq!(args, vec![1, 0, 1]);
}

#[test]
fn t2_nothing_lands_on_a_held_destination_through_the_end_and_it_is_free_afterwards() {
    // Property over many random inputs: while a long note is held (the groups from its head to
    // its end, inclusive), no other object has its destination; and the lane is usable after.
    let groups = vec![
        vec![ln(3, 4), single(1)],
        vec![single(2), single(5), mine(6)],
        vec![single(1), single(2), single(5), single(6), single(7)],
        vec![mine(3), single(4)],
        vec![single(1), single(2), single(5), single(6)],
        vec![single(1), single(2), single(3), single(4), single(5), single(6), single(7)],
    ];
    let mut freed_lane_used = false;
    for seed in 1..=300 {
        let mut rng = Lr2Mt19937::new(seed);
        let out = battle_srandom(&groups, 7, |n| rng.get_rand(n));
        let held = out[0][0];
        for (index, group) in out.iter().enumerate().take(5).skip(1) {
            for (item, &lane) in groups[index].iter().zip(group) {
                if item.lane == 3 {
                    assert_eq!(lane, held, "an object on the held lane follows the long note");
                } else {
                    assert_ne!(lane, held, "group {index} (held through group 4), seed {seed}");
                }
            }
        }
        // Group 5 follows the end position: every lane is free again, seven notes use all.
        let mut last = out[5].clone();
        last.sort_unstable();
        assert_eq!(last, vec![1, 2, 3, 4, 5, 6, 7]);
        freed_lane_used |= out[5][groups[5].iter().position(|i| i.lane == 1).unwrap()] == held;
        // The same lane is also reachable by other lanes' notes.
        freed_lane_used |= out[5].contains(&held);
    }
    assert!(freed_lane_used);
}

#[test]
fn t2_a_long_note_that_does_not_end_after_its_head_is_a_single_note() {
    // end == own group and end < own group: not held, so the next group can use its lane.
    let groups = vec![vec![ln(1, 0)], vec![single(2)], vec![ln(3, 1)], vec![single(4), single(5)]];
    let (out, args) = run_scripted(&groups, 5, &[0, 0, 0, 0, 0]);
    assert_eq!(args, vec![4, 4, 4, 4, 3]);
    // Group 1: F is all lanes, index 0 is lane 1. Group 3: F is all lanes too.
    assert_eq!(out, vec![vec![1], vec![1], vec![1], vec![1, 2]]);
}

// ---------------------------------------------------------------------------
// T3: the calls to GetRand.
// ---------------------------------------------------------------------------

#[test]
fn t3_get_rand_is_called_for_notes_then_mines_with_the_free_count_minus_one() {
    // K = 4. Group 0: single on 1, mine on 2, long note on 3 (ends at group 2), single on 4.
    // F = [1, 2, 3, 4]; N = [1, 3, 4]; M = [2].
    // Group 1: single on 1, mine on 2. Lane 3 is held (to lane 1 below), so
    // F = [2, 3, 4] (lane 1 is held as a destination), N = [1], M = [2].
    // Group 2 (the end position of the long note, still held): a mine only on lane 4.
    // Group 3: an empty group draws nothing.
    let groups = vec![
        vec![single(1), mine(2), ln(3, 2), single(4)],
        vec![single(1), mine(2)],
        vec![mine(4)],
        vec![],
    ];
    // Group 0: lane 1 -> F[2] = 3, F = [1, 2, 4]; lane 3 -> F[0] = 1, F = [2, 4];
    //          lane 4 -> F[1] = 4, F = [2]; mine lane 2 -> F[0] = 2.
    // Group 1: F = [2, 3, 4]; lane 1 -> F[1] = 3, F = [2, 4]; mine lane 2 -> F[1] = 4.
    // Group 2: F = [2, 3, 4]; the mine on lane 4 -> F[0] = 2.
    let script = [2, 0, 1, 0, 1, 1, 0];
    let (out, args) = run_scripted(&groups, 4, &script);
    assert_eq!(args, vec![3, 2, 1, 0, 2, 1, 2], "N in ascending order, then M, F count - 1");
    assert_eq!(out, vec![vec![3, 2, 1, 4], vec![3, 4], vec![2], vec![]]);
}

#[test]
fn t3_the_last_pick_of_a_full_chord_is_asked_with_zero() {
    let groups = vec![vec![single(1), single(2), single(3), single(4), single(5)]];
    let (out, args) = run_scripted(&groups, 5, &[0; 5]);
    assert_eq!(args, vec![4, 3, 2, 1, 0], "GetRand(0) is called too");
    assert_eq!(out, vec![vec![1, 2, 3, 4, 5]]);
    // Taking the last index each time reverses the lanes.
    let (out, _) = run_scripted(&groups, 5, &[4, 3, 2, 1, 0]);
    assert_eq!(out, vec![vec![5, 4, 3, 2, 1]]);
}

#[test]
fn t3_an_empty_group_and_a_group_of_held_lanes_do_not_draw() {
    let groups = vec![vec![ln(2, 3)], vec![], vec![mine(2)], vec![]];
    let (out, args) = run_scripted(&groups, 7, &[5]);
    assert_eq!(args, vec![6], "only the head of the long note draws");
    assert_eq!(out, vec![vec![6], vec![], vec![6], vec![]]);
}

#[test]
fn t3_a_sample_input_with_a_fixed_sequence_gives_a_fixed_output() {
    let groups = vec![
        vec![single(1), single(3), single(5)],
        vec![ln(2, 3), single(7)],
        vec![single(1), mine(4)],
        vec![single(2), single(6)],
        vec![],
    ];
    // Group 0: F = 1..=7. lane 1 -> F[4] = 5; F = [1,2,3,4,6,7]. lane 3 -> F[0] = 1;
    //   F = [2,3,4,6,7]. lane 5 -> F[3] = 6.
    // Group 1: F = 1..=7. lane 2 -> F[1] = 2 (ln); F = [1,3,4,5,6,7]. lane 7 -> F[5] = 7.
    // Group 2 (the long note is held; lane 2 -> 2): F = [1,3,4,5,6,7]. lane 1 -> F[2] = 4;
    //   F = [1,3,5,6,7]. mine lane 4 -> F[3] = 6.
    // Group 3 (the end position of the long note: still held): F = [1,3,4,5,6,7].
    //   lane 2 is held, so N = [6]: lane 6 -> F[0] = 1.
    let script = [4, 0, 3, 1, 5, 2, 3, 0];
    let (out, args) = run_scripted(&groups, 7, &script);
    assert_eq!(args, vec![6, 5, 4, 6, 5, 5, 4, 5]);
    assert_eq!(out, vec![vec![5, 1, 6], vec![2, 7], vec![4, 6], vec![2, 1], vec![]]);
}

// ---------------------------------------------------------------------------
// T4: mines.
// ---------------------------------------------------------------------------

#[test]
fn t4_a_mine_inside_a_long_note_goes_with_it_and_uses_no_random_number() {
    let groups = vec![vec![ln(4, 3)], vec![mine(4)], vec![single(4), mine(4)], vec![mine(4)]];
    let (out, args) = run_scripted(&groups, 7, &[2]);
    assert_eq!(args, vec![6], "one number for the head of the long note, none for the mines");
    assert_eq!(out, vec![vec![3], vec![3], vec![3, 3], vec![3]]);
}

#[test]
fn t4_a_group_of_mines_only_draws_for_every_mine_lane() {
    // Two mines on one lane count once; mines on three lanes draw three times.
    let groups = vec![vec![mine(1), mine(1), mine(3), mine(6)]];
    let (out, args) = run_scripted(&groups, 7, &[0, 0, 0]);
    assert_eq!(args, vec![6, 5, 4]);
    assert_eq!(out, vec![vec![1, 1, 2, 3]]);
}

#[test]
fn t4_a_lane_with_a_note_and_a_mine_is_a_note_lane() {
    // Lane 2 has a note and a mine: N = [2], M = [5]: the note lane draws first.
    let groups = vec![vec![mine(5), mine(2), single(2)]];
    let (out, args) = run_scripted(&groups, 7, &[6, 0]);
    assert_eq!(args, vec![6, 5]);
    // Lane 2 -> F[6] = 7; lane 5 (mine) -> F[0] = 1.
    assert_eq!(out, vec![vec![1, 7, 7]]);
}

#[test]
fn t4_an_object_outside_the_key_lanes_is_returned_unchanged() {
    let groups = vec![vec![single(0), single(1), single(9)]];
    let (out, args) = run_scripted(&groups, 7, &[3]);
    assert_eq!(args, vec![6]);
    assert_eq!(out, vec![vec![0, 4, 9]]);
}

#[test]
fn mirror_lane_reflects_the_key_lanes_only() {
    assert_eq!(mirror_lane(1, 7), 7);
    assert_eq!(mirror_lane(4, 7), 4);
    assert_eq!(mirror_lane(1, 5), 5);
    assert_eq!(mirror_lane(0, 7), 0);
    assert_eq!(mirror_lane(8, 7), 8);
}

// ---------------------------------------------------------------------------
// T5: the data file.
// ---------------------------------------------------------------------------

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A deterministic dense chart: notes, long notes (no note on a held lane, mines allowed) and
/// mines. The end of a long note is a group of its own when nothing else is there.
fn generated(keys: u8, group_count: usize, seed: u64) -> Vec<Vec<SrItem>> {
    let mut rng = XorShift(seed);
    let mut busy_until = vec![0usize; usize::from(keys) + 1];
    let mut groups: Vec<Vec<SrItem>> = Vec::new();
    for index in 0..group_count {
        let mut items = Vec::new();
        for lane in 1..=keys {
            let held = busy_until[usize::from(lane)] >= index && index > 0;
            let roll = rng.below(100);
            if held {
                if roll < 12 {
                    items.push(mine(lane));
                }
                continue;
            }
            if roll < 24 {
                items.push(single(lane));
            } else if roll < 31 && index + 2 < group_count {
                let end = index + 1 + rng.below(6) as usize;
                let end = end.min(group_count - 1);
                busy_until[usize::from(lane)] = end;
                items.push(ln(lane, end));
            } else if roll < 36 {
                items.push(mine(lane));
            }
        }
        groups.push(items);
    }
    groups
}

/// `(name, keys, lr2_seed, groups)` of every case of the data file.
fn cases() -> Vec<(&'static str, u8, u32, Vec<Vec<SrItem>>)> {
    vec![
        (
            "chords_7k",
            7,
            2179,
            vec![
                vec![single(1)],
                vec![single(2), single(5)],
                vec![single(1), single(3), single(7)],
                (1..=7).map(single).collect(),
                vec![single(4)],
                vec![single(2), single(3), single(4), single(5)],
                vec![single(6), single(7)],
                vec![single(1), single(1), single(2)],
            ],
        ),
        (
            "long_notes_7k",
            7,
            391,
            vec![
                vec![ln(2, 3), single(5)],
                vec![single(1), single(7)],
                vec![single(3), mine(4), ln(6, 5)],
                // The end position of the long note of lane 2 holds notes and a mine of its lane.
                vec![single(1), mine(2), single(7)],
                vec![single(2), single(4)],
                // The end position of the long note of lane 6 has no other object.
                vec![],
                vec![single(6)],
                // A long note that ends where it starts, and one that ends before: single notes.
                vec![ln(3, 7)],
                vec![ln(1, 7), single(3)],
                vec![single(1), single(2), single(3)],
            ],
        ),
        (
            "mines_7k",
            7,
            32766,
            vec![
                vec![mine(1), mine(4)],
                vec![single(2), mine(2), mine(3)],
                vec![mine(5)],
                vec![single(1), single(3), mine(1), mine(6), mine(7)],
                vec![ln(4, 6), mine(2)],
                vec![mine(4), mine(1)],
                vec![mine(4), single(5)],
                vec![],
                vec![mine(3)],
                vec![mine(4)],
            ],
        ),
        (
            "full_chord_5k",
            5,
            777,
            vec![
                (1..=5).map(single).collect(),
                vec![ln(1, 3), ln(3, 2), mine(5)],
                vec![single(2), single(4), single(5)],
                vec![single(2), mine(1)],
                vec![single(3), single(1)],
                vec![mine(2)],
            ],
        ),
        ("dense_5k", 5, 1, generated(5, 160, 0x5eed_0005)),
        ("dense_7k", 7, 12345, generated(7, 260, 0x5eed_0007)),
        ("dense_7k_other_seed", 7, 32766, generated(7, 120, 0x5eed_0107)),
    ]
}

fn item_json(item: &SrItem) -> Value {
    match item.kind {
        SrKind::Single => json!({ "lane": item.lane, "kind": "single" }),
        SrKind::Ln { end } => json!({ "lane": item.lane, "kind": "ln", "end": end }),
        SrKind::Mine => json!({ "lane": item.lane, "kind": "mine" }),
    }
}

/// One case as the data file has it.
fn case_json(name: &str, keys: u8, lr2_seed: u32, groups: &[Vec<SrItem>]) -> Value {
    let mut rng = Lr2Mt19937::new(lr2_seed);
    let mut rand_args = Vec::new();
    let destinations = battle_srandom(groups, keys, |n| {
        rand_args.push(n);
        rng.get_rand(n)
    });
    let mirrored: Vec<Vec<u8>> = destinations
        .iter()
        .map(|group| group.iter().map(|&lane| mirror_lane(lane, keys)).collect())
        .collect();
    json!({
        "name": name,
        "keys": keys,
        "lr2_seed": lr2_seed,
        "groups": groups
            .iter()
            .map(|group| group.iter().map(item_json).collect::<Vec<_>>())
            .collect::<Vec<_>>(),
        "rand_args": rand_args,
        "destinations": destinations,
        "destinations_mirrored": mirrored,
    })
}

fn data_document() -> Value {
    json!({
        "format": "battle_srandom_v1",
        "description": "Battle S-RANDOM (docs/battle.md 23.3). Input: keys, lr2_seed, groups. \
            Random numbers: SRand(lr2_seed), then GetRand(n) for each n of rand_args in order. \
            Output: destinations (lanes) in the shape of groups; destinations_mirrored is \
            keys + 1 - destination.",
        "cases": cases()
            .iter()
            .map(|(name, keys, seed, groups)| case_json(name, *keys, *seed, groups))
            .collect::<Vec<_>>(),
    })
}

/// The file text: one group per line, so that the file stays readable.
fn data_text(document: &Value) -> String {
    fn lines(rows: &Value) -> String {
        let rows = rows.as_array().expect("array");
        let body: Vec<String> =
            rows.iter().map(|row| format!("        {}", compact(row))).collect();
        format!("[\n{}\n      ]", body.join(",\n"))
    }
    fn compact(value: &Value) -> String {
        serde_json::to_string(value).expect("json")
    }
    let mut cases = Vec::new();
    for case in document["cases"].as_array().expect("cases") {
        cases.push(format!(
            "    {{\n      \"name\": {},\n      \"keys\": {},\n      \"lr2_seed\": {},\n      \"groups\": {},\n      \"rand_args\": {},\n      \"destinations\": {},\n      \"destinations_mirrored\": {}\n    }}",
            compact(&case["name"]),
            compact(&case["keys"]),
            compact(&case["lr2_seed"]),
            lines(&case["groups"]),
            compact(&case["rand_args"]),
            lines(&case["destinations"]),
            lines(&case["destinations_mirrored"]),
        ));
    }
    format!(
        "{{\n  \"format\": {},\n  \"description\": {},\n  \"cases\": [\n{}\n  ]\n}}\n",
        compact(&document["format"]),
        compact(&document["description"]),
        cases.join(",\n"),
    )
}

fn data_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/battle_srandom_v1.json")
}

#[test]
fn t5_the_data_file_matches_the_reference_implementation_and_the_lr2_sequence() {
    let document = data_document();
    let text = data_text(&document);
    let path = data_path();
    if std::env::var_os("UPDATE_BATTLE_SRANDOM_DATA").is_some() {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create the data folder");
        std::fs::write(&path, &text).expect("write the data file");
    }
    let stored = std::fs::read_to_string(&path).expect("tests/data/battle_srandom_v1.json");
    // A checkout may have CRLF line ends.
    let stored = stored.replace("\r\n", "\n");
    let parsed: Value = serde_json::from_str(&stored).expect("the data file is JSON");
    assert_eq!(parsed, document, "the data file differs from what the code makes");
    assert_eq!(stored, text, "the data file text differs (format only)");
}

#[test]
fn t5_the_data_file_covers_what_the_spec_asks_for() {
    let document = data_document();
    let cases = document["cases"].as_array().expect("cases");
    assert!(cases.len() >= 5);
    let has = |predicate: &dyn Fn(&Value) -> bool| -> bool {
        cases.iter().any(|case| {
            case["groups"]
                .as_array()
                .expect("groups")
                .iter()
                .flat_map(|group| group.as_array().expect("group"))
                .any(predicate)
        })
    };
    assert!(has(&|item| item["kind"] == "ln"), "long notes");
    assert!(has(&|item| item["kind"] == "mine"), "mines");
    assert!(cases.iter().any(|case| case["keys"] == 5), "5 keys");
    assert!(cases.iter().any(|case| case["keys"] == 7), "7 keys");
    // Simultaneous notes, a position without objects and an object at a long note's end.
    assert!(cases.iter().any(|case| {
        case["groups"].as_array().expect("groups").iter().any(|g| g.as_array().unwrap().len() >= 4)
    }));
    assert!(cases.iter().any(|case| {
        case["groups"].as_array().expect("groups").iter().any(|g| g.as_array().unwrap().is_empty())
    }));
    let long_notes_case = &cases[1];
    let groups = long_notes_case["groups"].as_array().expect("groups");
    assert_eq!(groups[0][0]["end"], 3);
    assert!(!groups[3].as_array().unwrap().is_empty(), "objects at the end position");
}
