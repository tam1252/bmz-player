//! Pure helpers of the arena round flow: ranking, the rival, the picker rotation, the staggered
//! release of a synchronised start and the champions (docs/battle-arena.md 2.3, 2.4, 13.1, 13.4,
//! 13.6).

use std::collections::BTreeMap;
use std::time::Duration;

/// Competition ranking (1, 1, 3) of `(seat, value)`: the larger the value, the better the rank;
/// equal values share a rank and the next rank is skipped (docs/battle-arena.md 2.3).
pub(super) fn ranks(values: &[(u8, u32)]) -> BTreeMap<u8, u32> {
    values
        .iter()
        .map(|&(seat, value)| {
            let better = values.iter().filter(|&&(_, other)| other > value).count();
            (seat, u32::try_from(better).unwrap_or(u32::MAX).saturating_add(1))
        })
        .collect()
}

/// The seat the score difference is taken against (docs/battle-arena.md 2.4): the best ranked
/// other player when `me` is first (also tied for first), the first place otherwise. Ties go to
/// the smaller seat, which is the one further left in the graph. `values` holds every player,
/// including `me`. `None` when `me` is not among them or alone.
pub(super) fn rival(me: u8, values: &[(u8, u32)]) -> Option<u8> {
    let ranks = ranks(values);
    ranks.get(&me)?;
    values
        .iter()
        .filter(|&&(seat, _)| seat != me)
        .map(|&(seat, _)| (ranks.get(&seat).copied().unwrap_or(u32::MAX), seat))
        .min()
        .map(|(_, seat)| seat)
}

/// The seat after `prev` in seat order (the first seat when `prev` was the last, or when it is
/// gone and nothing larger is left): the rotation of the picker (docs/battle-arena.md 13.1).
/// `seats` ascending; `None` when there are no seats.
pub(super) fn next_after(prev: u8, seats: &[u8]) -> Option<u8> {
    seats.iter().copied().find(|&seat| seat > prev).or_else(|| seats.first().copied())
}

/// When each player gets its release so that all of them arrive together (docs/battle-arena.md
/// 13.4): the one with the longest one way time first, the others after "longest - own".
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ReleasePlan {
    /// `(seat, wait before sending)` for the other players.
    pub to: Vec<(u8, Duration)>,
    /// Wait before the host's own `release_start`: the longest one way time.
    pub own: Duration,
}

pub(super) fn release_plan(one_way: &[(u8, Duration)]) -> ReleasePlan {
    let longest = one_way.iter().map(|&(_, d)| d).max().unwrap_or(Duration::ZERO);
    ReleasePlan {
        to: one_way.iter().map(|&(seat, d)| (seat, longest.saturating_sub(d))).collect(),
        own: longest,
    }
}

/// The seats with the most first places; empty when nobody has any (docs/battle-arena.md 13.6).
pub(super) fn champions(firsts: &BTreeMap<u8, u32>) -> Vec<u8> {
    let best = firsts.values().copied().max().unwrap_or(0);
    if best == 0 {
        return Vec::new();
    }
    firsts.iter().filter(|&(_, &count)| count == best).map(|(&seat, _)| seat).collect()
}

/// Name of a clear lamp (0..=10, link protocol 3.3) as the UI state spells it.
pub(super) fn clear_name(clear: u8) -> &'static str {
    match clear {
        0 => "no_play",
        1 => "failed",
        2 => "assist_easy",
        3 => "light_assist_easy",
        4 => "easy",
        5 => "normal",
        6 => "hard",
        7 => "ex_hard",
        8 => "full_combo",
        9 => "perfect",
        _ => "max",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn ties_share_a_rank_and_the_next_is_skipped() {
        let ranks = ranks(&[(1, 10), (2, 20), (3, 20), (4, 5)]);
        assert_eq!(ranks[&2], 1);
        assert_eq!(ranks[&3], 1);
        assert_eq!(ranks[&1], 3);
        assert_eq!(ranks[&4], 4);
        assert!(super::ranks(&[]).is_empty());
    }

    #[test]
    fn the_rival_is_the_runner_up_for_the_leader_and_the_leader_otherwise() {
        // me (seat 2) leads: the best of the others.
        assert_eq!(rival(2, &[(1, 30), (2, 50), (3, 40), (4, 10)]), Some(3));
        // me is second: the leader.
        assert_eq!(rival(2, &[(1, 60), (2, 50), (3, 40)]), Some(1));
        // me is last of four: still the leader.
        assert_eq!(rival(4, &[(1, 60), (2, 50), (3, 40), (4, 0)]), Some(1));
        // tied for first: the best other, which is the tied one.
        assert_eq!(rival(3, &[(1, 50), (3, 50), (4, 10)]), Some(1));
        // tied leaders and me below: the left-most (smaller seat) of them.
        assert_eq!(rival(4, &[(2, 50), (3, 50), (4, 10)]), Some(2));
        // me leading with others tied below me: the smaller seat.
        assert_eq!(rival(1, &[(1, 90), (2, 50), (3, 50)]), Some(2));
        assert_eq!(rival(1, &[(1, 90)]), None);
        assert_eq!(rival(9, &[(1, 90)]), None);
    }

    #[test]
    fn the_picker_rotates_through_the_seats_and_wraps() {
        assert_eq!(next_after(1, &[1, 2, 4]), Some(2));
        assert_eq!(next_after(2, &[1, 2, 4]), Some(4));
        assert_eq!(next_after(4, &[1, 2, 4]), Some(1));
        // The previous picker is gone: continue from its seat.
        assert_eq!(next_after(3, &[1, 2, 4]), Some(4));
        assert_eq!(next_after(5, &[1, 2, 4]), Some(1));
        assert_eq!(next_after(1, &[]), None);
    }

    #[test]
    fn the_release_arrives_everywhere_at_the_same_time() {
        let plan = release_plan(&[(2, ms(10)), (3, ms(80)), (4, ms(30))]);
        assert_eq!(plan.own, ms(80));
        assert_eq!(plan.to, vec![(2, ms(70)), (3, ms(0)), (4, ms(50))]);
        for (&(seat, wait), (_, one_way)) in
            plan.to.iter().zip([(2, ms(10)), (3, ms(80)), (4, ms(30))])
        {
            assert_eq!(wait + one_way, plan.own, "seat {seat}");
        }
        assert_eq!(release_plan(&[]), ReleasePlan { to: Vec::new(), own: ms(0) });
    }

    #[test]
    fn the_champions_share_the_most_first_places() {
        let firsts = |pairs: &[(u8, u32)]| pairs.iter().copied().collect::<BTreeMap<_, _>>();
        assert_eq!(champions(&firsts(&[(1, 2), (2, 1), (3, 2)])), vec![1, 3]);
        assert_eq!(champions(&firsts(&[(1, 0), (2, 0)])), Vec::<u8>::new());
        assert_eq!(champions(&firsts(&[])), Vec::<u8>::new());
        assert_eq!(champions(&firsts(&[(5, 3)])), vec![5]);
    }

    #[test]
    fn clear_lamps_have_names() {
        assert_eq!(clear_name(1), "failed");
        assert_eq!(clear_name(6), "hard");
        assert_eq!(clear_name(7), "ex_hard");
        assert_eq!(clear_name(8), "full_combo");
        assert_eq!(clear_name(10), "max");
    }
}
