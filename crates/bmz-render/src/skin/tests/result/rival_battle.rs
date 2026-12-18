//! docs/battle.md 13.2: the RIVAL number refs on Result read the battle opponent.

use super::*;
use crate::snapshot::OpponentRenderSnapshot;

fn result_state(opponent: Option<OpponentRenderSnapshot>) -> SkinDrawState {
    let crate::scene::AppSceneSnapshot::Result(mut snapshot) = crate::sample::sample_result_scene()
    else {
        unreachable!("sample_result_scene is a Result");
    };
    snapshot.battle_opponent = opponent;
    crate::plan::result_skin_draw_state(&snapshot, 0)
}

#[test]
fn result_rival_refs_read_the_battle_opponent() {
    let opponent = OpponentRenderSnapshot {
        ex_score: 123,
        max_combo: 45,
        total_notes: 100,
        judge_counts: DisplayJudgeCounts {
            pgreat: 50,
            great: 23,
            good: 7,
            bad: 4,
            poor: 6,
            ..Default::default()
        },
        ..Default::default()
    };
    let state = result_state(Some(opponent));
    assert_eq!(skin_state_number(271, &state), Some(123));
    assert_eq!(skin_state_number(275, &state), Some(45));
    assert_eq!(skin_state_number(276, &state), Some(10));
    for (ref_id, count) in [(280, 50), (281, 23), (282, 7), (283, 4), (284, 6)] {
        assert_eq!(skin_state_number(ref_id, &state), Some(count), "ref {ref_id}");
    }
    assert!(skin_state_number(285, &state).is_some());
    assert!(skin_state_number(289, &state).is_some());
}

#[test]
fn result_rival_refs_are_unchanged_without_an_opponent() {
    let state = result_state(None);
    for ref_id in [271, 275, 276, 280, 281, 282, 283, 284, 285, 289] {
        assert_eq!(skin_state_number(ref_id, &state), None, "ref {ref_id}");
    }
}

fn opponent_values() -> OpponentRenderSnapshot {
    OpponentRenderSnapshot {
        fast_slow_counts: crate::snapshot::FastSlowJudgeCounts {
            fast_great: 3,
            fast_poor: 1,
            fast_empty_poor: 2,
            slow_good: 4,
            slow_bad: 5,
            ..Default::default()
        },
        timing_average_ms: Some(-12.34),
        timing_stddev_ms: Some(5.67),
        combo_break: 6,
        judge_counts: DisplayJudgeCounts { empty_poor: 2, ..Default::default() },
        clear_lamp: 5,
        gauge_type: 3,
        gauge: 61.9,
        all_notes_processed: true,
        ..Default::default()
    }
}

#[test]
fn opponent_extension_refs_read_the_opponent_on_play_and_result() {
    let play = SkinDrawState {
        play_screen: true,
        lr2_opponent: Some(opponent_values()),
        ..SkinDrawState::default()
    };
    let result = result_state(Some(opponent_values()));
    for state in [&play, &result] {
        let get = |id| skin_state_number(id, state);
        assert_eq!(get(SKIN_REF_BMZ_OPPONENT_FAST), Some(3 + 1 + 2));
        assert_eq!(get(SKIN_REF_BMZ_OPPONENT_SLOW), Some(4 + 5));
        assert_eq!(get(SKIN_REF_BMZ_OPPONENT_TIMING_AVG), Some(-12));
        assert_eq!(get(SKIN_REF_BMZ_OPPONENT_TIMING_AVG_FRACTION), Some(-34));
        assert_eq!(get(SKIN_REF_BMZ_OPPONENT_TIMING_STDDEV), Some(5));
        assert_eq!(get(SKIN_REF_BMZ_OPPONENT_TIMING_STDDEV_FRACTION), Some(67));
        assert_eq!(get(SKIN_REF_BMZ_OPPONENT_COMBO_BREAK), Some(6));
        assert_eq!(get(SKIN_REF_BMZ_OPPONENT_EMPTY_POOR), Some(2));
        assert_eq!(get(SKIN_REF_BMZ_OPPONENT_CLEAR_LAMP), Some(5));
        assert_eq!(get(SKIN_REF_BMZ_OPPONENT_GAUGE_TYPE), Some(3));
        assert_eq!(get(SKIN_REF_BMZ_OPPONENT_GAUGE_VALUE), Some(61));
        assert!(test_skin_op(SKIN_OPTION_BMZ_OPPONENT_PRESENT, &[], state));
        assert!(test_skin_op(SKIN_OPTION_BMZ_OPPONENT_ALL_NOTES_PROCESSED, &[], state));
    }
}

#[test]
fn opponent_extension_refs_have_no_value_without_an_opponent() {
    let none_play = SkinDrawState { play_screen: true, ..SkinDrawState::default() };
    let none_result = result_state(None);
    for state in [&none_play, &none_result] {
        for id in SKIN_REF_BMZ_OPPONENT_FAST..=SKIN_REF_BMZ_OPPONENT_GAUGE_VALUE {
            assert_eq!(skin_state_number(id, state), None, "ref {id}");
        }
        assert!(!test_skin_op(SKIN_OPTION_BMZ_OPPONENT_PRESENT, &[], state));
        assert!(!test_skin_op(SKIN_OPTION_BMZ_OPPONENT_ALL_NOTES_PROCESSED, &[], state));
    }
    // Replay opponents have no timing statistics: those two stay empty.
    let replay = SkinDrawState {
        lr2_opponent: Some(OpponentRenderSnapshot::default()),
        ..SkinDrawState::default()
    };
    assert_eq!(skin_state_number(SKIN_REF_BMZ_OPPONENT_TIMING_AVG, &replay), None);
    assert_eq!(skin_state_number(SKIN_REF_BMZ_OPPONENT_FAST, &replay), Some(0));
}
