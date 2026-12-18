//! The battle S-RANDOM (docs/battle.md 23.3, 23.5): the destinations of the visible objects of
//! the key lanes are decided by the reference implementation of `bms-battle-proto` from the LR2
//! random sequence that is left after the chart's `#RANDOM`.
//!
//! The groups are the chart positions (`ChartTick`): the objects of one tick are one group, and
//! the end tick of a long note is a group of its own when nothing else is there. Single notes,
//! long note heads and mines of the key lanes are the objects. Anything else in a key lane
//! (keysound-only notes, dummy objects, potions) takes no part and uses no random number; it is
//! placed with the lane map of its own tick, or the held long note of its lane, or stays.

use super::*;
use bms_battle_proto::battle_srandom::{SrItem, SrKind, battle_srandom};
use bmz_chart::lr2_random::Lr2Mt19937;
use bmz_core::time::ChartTick;
use std::collections::{BTreeMap, HashMap};

/// The number of key lanes the battle S-RANDOM covers: 5 and 7 key single play.
pub(super) fn battle_srandom_keys(key_mode: KeyMode) -> Option<u8> {
    match key_mode {
        KeyMode::K5 => Some(5),
        KeyMode::K7 => Some(7),
        _ => None,
    }
}

/// A long note being held in the original chart: lane, destination and the ticks it spans.
struct Span {
    from: u8,
    to: u8,
    start: ChartTick,
    end: ChartTick,
}

/// Arranges the key lanes of `chart` by the battle S-RANDOM with `rng`, which must be the LR2
/// sequence right after the `#RANDOM` resolution. The scratch and the note ids are not touched.
/// A chart of another key mode is left as it is.
pub(super) fn apply_battle_srandom(chart: &mut PlayableChart, rng: &mut Lr2Mt19937) {
    let Some(keys) = battle_srandom_keys(chart.metadata.key_mode) else {
        return;
    };
    let first = Lane::Key1.index();
    let lane_index = |key: u8| first + usize::from(key) - 1;
    let key_of = |lane: Lane| -> Option<u8> {
        let index = lane.index();
        (first..first + usize::from(keys)).contains(&index).then(|| (index - first + 1) as u8)
    };

    // Long note heads with a real span, and the note that ends each of them.
    let mut ends: HashMap<NoteId, (ChartTick, NoteId)> = HashMap::new();
    for pair in &chart.long_notes {
        ends.insert(pair.start_note_id, (pair.end_tick, pair.end_note_id));
    }

    // The positions: the ticks of the objects and the end ticks of the long notes.
    let mut positions: BTreeMap<ChartTick, usize> = BTreeMap::new();
    for key in 1..=keys {
        for note in &chart.lane_notes[lane_index(key)] {
            match note.kind {
                NoteKind::Tap | NoteKind::Mine => {
                    positions.insert(note.tick, 0);
                }
                NoteKind::LongStart => {
                    positions.insert(note.tick, 0);
                    if let Some(&(end_tick, _)) = ends.get(&note.id) {
                        positions.insert(end_tick, 0);
                    }
                }
                _ => {}
            }
        }
    }
    for (index, value) in positions.values_mut().enumerate() {
        *value = index;
    }

    // The objects, by group.
    let mut groups: Vec<Vec<SrItem>> = vec![Vec::new(); positions.len()];
    let mut slots: HashMap<NoteId, (usize, usize)> = HashMap::new();
    let mut objects: Vec<&NoteEvent> = Vec::new();
    for key in 1..=keys {
        objects.extend(chart.lane_notes[lane_index(key)].iter());
    }
    // The order inside a group does not matter to the result; fix it for a stable layout.
    objects.sort_by_key(|note| (note.tick, note.lane.index(), note.id));
    for note in objects {
        let Some(lane) = key_of(note.lane) else { continue };
        let kind = match note.kind {
            NoteKind::Tap => SrKind::Single,
            NoteKind::Mine => SrKind::Mine,
            NoteKind::LongStart => match ends.get(&note.id) {
                Some(&(end_tick, _)) => SrKind::Ln { end: positions[&end_tick] },
                None => SrKind::Single,
            },
            _ => continue,
        };
        let group = positions[&note.tick];
        slots.insert(note.id, (group, groups[group].len()));
        groups[group].push(SrItem { lane, kind });
    }

    let destinations = battle_srandom(&groups, keys, |n| rng.get_rand(n));

    // The lane maps of the groups and the spans of the long notes, for what is not an object.
    let mut lane_maps: Vec<HashMap<u8, u8>> = vec![HashMap::new(); groups.len()];
    let mut spans: Vec<Span> = Vec::new();
    for (group, items) in groups.iter().enumerate() {
        for (item, &to) in items.iter().zip(&destinations[group]) {
            lane_maps[group].entry(item.lane).or_insert(to);
        }
    }
    for note in chart.lane_notes.iter().flatten() {
        let (Some(&(group, item)), Some(from)) = (slots.get(&note.id), key_of(note.lane)) else {
            continue;
        };
        if let SrKind::Ln { end } = groups[group][item].kind
            && end > group
            && let Some(&(end_tick, _)) = ends.get(&note.id)
        {
            spans.push(Span {
                from,
                to: destinations[group][item],
                start: note.tick,
                end: end_tick,
            });
        }
    }
    // The end note of a long note goes with its head.
    let mut end_follows: HashMap<NoteId, u8> = HashMap::new();
    for (&head, &(group, item)) in &slots {
        if let Some(&(_, end_note)) = ends.get(&head) {
            end_follows.insert(end_note, destinations[group][item]);
        }
    }

    let mut moved: Vec<NoteEvent> = Vec::new();
    for key in 1..=keys {
        let lane_notes = std::mem::take(&mut chart.lane_notes[lane_index(key)]);
        for mut note in lane_notes {
            let destination = if let Some(&(group, item)) = slots.get(&note.id) {
                destinations[group][item]
            } else if let Some(&to) = end_follows.get(&note.id) {
                to
            } else {
                let from = key;
                positions
                    .get(&note.tick)
                    .and_then(|&group| lane_maps[group].get(&from).copied())
                    .or_else(|| {
                        spans
                            .iter()
                            .find(|span| {
                                span.from == from
                                    && span.start <= note.tick
                                    && note.tick <= span.end
                            })
                            .map(|span| span.to)
                    })
                    .unwrap_or(from)
            };
            note.lane = Lane::ALL[lane_index(destination)];
            moved.push(note);
        }
    }
    let mut head_lane: HashMap<NoteId, Lane> = HashMap::new();
    for note in moved {
        if matches!(note.kind, NoteKind::LongStart) {
            head_lane.insert(note.id, note.lane);
        }
        chart.lane_notes[note.lane.index()].push(note);
    }
    for pair in &mut chart.long_notes {
        if let Some(&lane) = head_lane.get(&pair.start_note_id) {
            pair.lane = lane;
        }
    }
    for lane_notes in &mut chart.lane_notes {
        lane_notes.sort_by_key(|note| (note.time, note.id));
    }
}
