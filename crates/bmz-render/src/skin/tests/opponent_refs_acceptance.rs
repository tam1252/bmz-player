//! docs/battle.md 13.5 G5 / docs/skin.md "Battle Opponent Refs" (20300..=20312): the BMZ extension
//! refs read the battle opponent on a Result draw state and on a Play draw state, and read no value
//! (numbers) / false (options) without an opponent. Expected values are written from the table in
//! skin.md and from the player-side refs they mirror (423 / 424 / 374-377 / 425 / 421-422 / 370 /
//! 44 / 107), not read back from the implementation.

use super::*;
use crate::snapshot::{DisplayJudgeCounts, FastSlowJudgeCounts, OpponentRenderSnapshot};

/// Every BMZ extension number ref of the opponent block (20301..=20311).
const OPPONENT_NUMBER_REFS: std::ops::RangeInclusive<i32> = 20_301..=20_311;
const OPPONENT_OPTION_REFS: [i32; 2] = [20_300, 20_312];

fn result_with(opponent: Option<OpponentRenderSnapshot>) -> SkinDrawState {
    let crate::scene::AppSceneSnapshot::Result(mut snapshot) = crate::sample::sample_result_scene()
    else {
        unreachable!("sample_result_scene is a Result");
    };
    snapshot.battle_opponent = opponent;
    crate::plan::result_skin_draw_state(&snapshot, 0)
}

fn play_with(opponent: Option<OpponentRenderSnapshot>) -> SkinDrawState {
    SkinDrawState { play_screen: true, lr2_opponent: opponent, ..SkinDrawState::default() }
}

/// Distinct values per ref so that a mix-up between two refs fails.
fn opponent() -> OpponentRenderSnapshot {
    OpponentRenderSnapshot {
        fast_slow_counts: FastSlowJudgeCounts {
            // PGREAT is excluded from the FAST / SLOW sums (refs 423 / 424).
            fast_pgreat: 9,
            slow_pgreat: 7,
            fast_great: 3,
            fast_good: 1,
            fast_bad: 2,
            fast_poor: 1,
            fast_empty_poor: 2,
            slow_great: 1,
            slow_good: 4,
            slow_bad: 5,
            slow_poor: 6,
            slow_empty_poor: 1,
        },
        // -12.25 ms: integer part -12, fraction -25 (same sign as the integer part).
        timing_average_ms: Some(-12.25),
        // 5.25 ms: integer 5, fraction 25.
        timing_stddev_ms: Some(5.25),
        combo_break: 6,
        judge_counts: DisplayJudgeCounts { empty_poor: 2, ..Default::default() },
        clear_lamp: 5,
        gauge_type: 3,
        gauge: 61.9,
        all_notes_processed: true,
        ..Default::default()
    }
}

/// The numbers the opponent() values must produce, ref by ref.
fn expected_numbers() -> [(i32, Option<i64>); 11] {
    [
        // FAST: great 3 + good 1 + bad 2 + poor 1 + empty POOR 2 = 9 (PGREAT 9 excluded).
        (20_301, Some(9)),
        // SLOW: great 1 + good 4 + bad 5 + poor 6 + empty POOR 1 = 17 (PGREAT 7 excluded).
        (20_302, Some(17)),
        (20_303, Some(-12)),
        (20_304, Some(-25)),
        (20_305, Some(5)),
        (20_306, Some(25)),
        (20_307, Some(6)),
        (20_308, Some(2)),
        (20_309, Some(5)),
        (20_310, Some(3)),
        (20_311, Some(61)),
    ]
}

#[test]
fn g5_every_number_ref_returns_the_opponent_value_on_result_and_play() {
    for state in [play_with(Some(opponent())), result_with(Some(opponent()))] {
        for (id, expected) in expected_numbers() {
            assert_eq!(skin_state_number(id, &state), expected, "ref {id}");
        }
    }
}

#[test]
fn g5_both_option_refs_are_true_on_result_and_play_with_an_opponent() {
    let unfinished = OpponentRenderSnapshot { all_notes_processed: false, ..opponent() };
    for state in [play_with(Some(unfinished.clone())), result_with(Some(unfinished))] {
        assert!(test_skin_op(20_300, &[], &state), "20300 opponent present");
        assert!(!test_skin_op(20_312, &[], &state), "20312 false: the opponent has notes left");
    }
    for state in [play_with(Some(opponent())), result_with(Some(opponent()))] {
        assert!(test_skin_op(20_312, &[], &state), "20312 opponent processed all notes");
    }
}

#[test]
fn g5_the_clear_lamp_ref_returns_every_lamp_from_0_to_10() {
    for lamp in 0..=10_u8 {
        let state = result_with(Some(OpponentRenderSnapshot { clear_lamp: lamp, ..opponent() }));
        assert_eq!(skin_state_number(20_309, &state), Some(i64::from(lamp)), "lamp {lamp}");
    }
}

#[test]
fn g5_fraction_refs_are_0_to_99_and_take_the_sign_of_the_integer_part() {
    let positive = OpponentRenderSnapshot {
        timing_average_ms: Some(7.25),
        timing_stddev_ms: Some(99.5),
        ..opponent()
    };
    let state = result_with(Some(positive));
    assert_eq!(skin_state_number(20_303, &state), Some(7));
    assert_eq!(skin_state_number(20_304, &state), Some(25));
    assert_eq!(skin_state_number(20_305, &state), Some(99));
    assert_eq!(skin_state_number(20_306, &state), Some(50));
}

#[test]
fn g5_timing_refs_have_no_value_without_timing_statistics() {
    // A replay opponent (no timing statistics): the two timing integers and fractions are empty.
    let replay =
        OpponentRenderSnapshot { timing_average_ms: None, timing_stddev_ms: None, ..opponent() };
    for state in [play_with(Some(replay.clone())), result_with(Some(replay))] {
        for id in [20_303, 20_304, 20_305, 20_306] {
            assert_eq!(skin_state_number(id, &state), None, "ref {id}");
        }
        assert_eq!(skin_state_number(20_301, &state), Some(9), "FAST still counted");
    }
}

#[test]
fn g5_without_an_opponent_every_number_is_none_and_both_options_are_false() {
    for state in [play_with(None), result_with(None)] {
        for id in OPPONENT_NUMBER_REFS {
            assert_eq!(skin_state_number(id, &state), None, "ref {id}");
        }
        for id in OPPONENT_OPTION_REFS {
            assert!(!test_skin_op(id, &[], &state), "option {id}");
        }
    }
}

#[test]
fn g5_ids_just_outside_the_block_are_unaffected() {
    // 20299 and 20313 are not in the BMZ opponent block: they keep returning nothing, with or
    // without an opponent present.
    for state in [
        play_with(None),
        result_with(None),
        play_with(Some(opponent())),
        result_with(Some(opponent())),
    ] {
        assert_eq!(skin_state_number(20_299, &state), None, "20299");
        assert_eq!(skin_state_number(20_313, &state), None, "20313");
        assert!(!test_skin_op(20_299, &[], &state), "option 20299");
        assert!(!test_skin_op(20_313, &[], &state), "option 20313");
    }
}
