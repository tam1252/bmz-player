//! Reference implementation of the battle S-RANDOM (docs/battle.md 23.3).
//!
//! The battle S-RANDOM decides the destination lane of every visible object of the key lanes
//! from the LR2 random sequence, by position only (no times, so that programs which compute
//! times slightly differently still agree). It has no rule against repeating a lane: only
//! objects of the same position and the lanes of held long notes are kept apart.
//!
//! The function takes the random numbers as an argument, so this module owns no random number
//! generator. BMZ and the simulated player feed it the LR2 sequence ([`crate::lr2_random`]); the
//! OpenLR2-Battle side reads the data of `tests/data/battle_srandom_v1.json` and must give the
//! same destinations.

/// What an object is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SrKind {
    /// A single note.
    Single,
    /// The head of a long note. `end` is the index of the group (position) where it ends.
    /// A long note whose `end` is not after its own group counts as a single note.
    Ln { end: usize },
    /// A mine.
    Mine,
}

/// One object of a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SrItem {
    /// Original key lane, `1..=keys`. An object outside this range is returned unchanged and
    /// takes no part in the arrangement.
    pub lane: u8,
    pub kind: SrKind,
}

/// A long note being held: its original lane, its destination and the group where it ends.
#[derive(Debug, Clone, Copy)]
struct Held {
    from: u8,
    to: u8,
    end: usize,
}

/// Decides the destination of every object (docs/battle.md 23.3).
///
/// `groups` are the positions in ascending order; each holds the objects of that position. A
/// group may be empty (the end of a long note that has no other object). `keys` is the number
/// of key lanes (7 or 5). `get_rand(n)` returns an integer in `0..=n` from the LR2 sequence; it
/// is called even when `n` is 0, and never for a group without objects to place.
///
/// Returns the destination lane of each object, in the shape of `groups`. A mirror
/// (`arm.mirror`) is applied by the caller afterwards: [`mirror_lane`].
pub fn battle_srandom(
    groups: &[Vec<SrItem>],
    keys: u8,
    mut get_rand: impl FnMut(i64) -> i64,
) -> Vec<Vec<u8>> {
    let mut held: Vec<Held> = Vec::new();
    let mut out = Vec::with_capacity(groups.len());
    for (index, items) in groups.iter().enumerate() {
        // 1. A long note that ended before this position no longer holds its lane. One that ends
        //    at this position is still held.
        held.retain(|h| h.end >= index);
        // 2. The free destinations, in ascending order.
        let mut free: Vec<u8> =
            (1..=keys).filter(|lane| !held.iter().any(|h| h.to == *lane)).collect();
        // 3. The original lanes of this group that are not held, split into the lanes with a
        //    single note or a long note (N) and the lanes with only mines (M).
        let mut note_lanes = Vec::new();
        let mut mine_lanes = Vec::new();
        for lane in 1..=keys {
            if held.iter().any(|h| h.from == lane) {
                continue;
            }
            let mut has_note = false;
            let mut has_mine = false;
            for item in items.iter().filter(|item| item.lane == lane) {
                if item.kind == SrKind::Mine {
                    has_mine = true;
                } else {
                    has_note = true;
                }
            }
            if has_note {
                note_lanes.push(lane);
            } else if has_mine {
                mine_lanes.push(lane);
            }
        }
        // 4. and 5. N in ascending order, then M: one random number each.
        let mut chosen = vec![0u8; usize::from(keys) + 1];
        for lane in note_lanes.into_iter().chain(mine_lanes) {
            // `free` cannot run out for a well-formed input (docs/battle.md 23.3); the fallback
            // only keeps a malformed input from panicking.
            let count = free.len() as i64;
            let pick = get_rand(count - 1).clamp(0, (count - 1).max(0)) as usize;
            chosen[usize::from(lane)] = if free.is_empty() { lane } else { free.remove(pick) };
        }
        // 6. Move the objects. A lane of a held long note takes that note's destination and
        //    uses no random number.
        let destinations: Vec<u8> = items
            .iter()
            .map(|item| {
                if !(1..=keys).contains(&item.lane) {
                    item.lane
                } else if let Some(h) = held.iter().find(|h| h.from == item.lane) {
                    h.to
                } else {
                    chosen[usize::from(item.lane)]
                }
            })
            .collect();
        // 7. The long notes of this group are held from now on.
        for (item, &to) in items.iter().zip(&destinations) {
            if let SrKind::Ln { end } = item.kind
                && end > index
                && (1..=keys).contains(&item.lane)
            {
                held.push(Held { from: item.lane, to, end });
            }
        }
        out.push(destinations);
    }
    out
}

/// The destination of a left-right mirror (`arm.mirror`) over `keys` key lanes: `keys + 1 - lane`.
pub fn mirror_lane(lane: u8, keys: u8) -> u8 {
    if (1..=keys).contains(&lane) { keys + 1 - lane } else { lane }
}
