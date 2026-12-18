//! docs/battle.md 13.4 D7: on Result, the RIVAL number refs read the battle opponent when there is one.
//! Expected values are computed from the judge counts sent in the snapshot, not from the implementation.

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

fn opponent_with(counts: [u32; 5]) -> OpponentRenderSnapshot {
    OpponentRenderSnapshot {
        ex_score: 321,
        max_combo: 77,
        total_notes: 200,
        judge_counts: DisplayJudgeCounts {
            pgreat: counts[0],
            great: counts[1],
            good: counts[2],
            bad: counts[3],
            poor: counts[4],
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn result_rival_judge_counts_and_bp_are_the_opponent_values() {
    let state = result_state(Some(opponent_with([40, 30, 20, 6, 4])));
    assert_eq!(skin_state_number(280, &state), Some(40));
    assert_eq!(skin_state_number(281, &state), Some(30));
    assert_eq!(skin_state_number(282, &state), Some(20));
    assert_eq!(skin_state_number(283, &state), Some(6), "BAD");
    assert_eq!(skin_state_number(284, &state), Some(4), "POOR");
    // 276 (BP) = BAD + POOR, as on the play state.
    assert_eq!(skin_state_number(276, &state), Some(10));
    assert_eq!(skin_state_number(271, &state), Some(321));
    assert_eq!(skin_state_number(275, &state), Some(77));
}

#[test]
fn result_rival_judge_rates_follow_the_play_state_derivation() {
    let state = result_state(Some(opponent_with([40, 30, 20, 6, 4])));
    let notes = i64::from(state.select_total_notes.max(state.total_notes));
    assert!(notes > 0, "the sample result has notes");
    for (ref_id, count) in [(285, 40_i64), (286, 30), (287, 20), (288, 6), (289, 4)] {
        assert_eq!(
            skin_state_number(ref_id, &state),
            Some(count * 100 / notes),
            "rate ref {ref_id}"
        );
    }
}

#[test]
fn result_rival_refs_without_an_opponent_stay_empty() {
    // Without a battle opponent the refs are the same as before the RIVAL fields existed: unset.
    let state = result_state(None);
    for ref_id in [271, 275, 276, 280, 284, 285, 289] {
        assert_eq!(skin_state_number(ref_id, &state), None, "ref {ref_id}");
    }
}
