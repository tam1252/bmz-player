//! Battle Link の `projected_target_ex_score`（docs/battle.md 4.6）。
//! Someなら相手の現在値を使い、Noneなら従来の「最終ターゲット × 進行率」のままであること。

use super::*;

/// 100ノーツの途中（50ノーツ）、最終ターゲット150、自分のEX 80。
fn target_state(projected: Option<u32>) -> SkinDrawState {
    SkinDrawState {
        total_notes: 100,
        past_notes: 50,
        ex_score: 80,
        target_ex_score: Some(150),
        projected_target_ex_score: projected,
        ..SkinDrawState::default()
    }
}

/// 従来式（projected_target_ex_score が無い場合）: 最終ターゲット × 進行率。
fn legacy_projected_target(final_target: u32, past: u32, total: u32) -> u32 {
    if total == 0 {
        return final_target;
    }
    let past = past.min(total);
    ((final_target as u64 * past as u64) / total as u64) as u32
}

#[test]
fn battle_link_graph_114_uses_projected_target_when_some() {
    // 相手の現在値 70 を、EXの最大値（total * 2 = 200）で割った値。最終ターゲットからの投影（75）とは違う。
    let state = target_state(Some(70));
    let value = skin_state_float_number(114, &state).unwrap();
    assert!((value - 70.0 / 200.0).abs() < 1e-6, "graph 114 = {value}");
    assert!((value - 0.375).abs() > 0.01);
}

#[test]
fn battle_link_graph_114_without_projection_keeps_legacy_formula() {
    let state = target_state(None);
    let legacy = (150.0_f64 * 50.0 / (100.0_f64.powi(2) * 2.0)) as f32;
    let value = skin_state_float_number(114, &state).unwrap();
    assert_eq!(value, legacy);
    assert!((value - 0.375).abs() < 1e-6);

    // ターゲットが無ければ 0。
    let none = SkinDrawState { total_notes: 100, past_notes: 50, ..SkinDrawState::default() };
    assert_eq!(skin_state_float_number(114, &none), Some(0.0));
}

#[test]
fn battle_link_number_153_uses_projected_target_when_some() {
    // 80 - 70（相手の現在値）。従来式なら 80 - 75 になる。
    assert_eq!(skin_state_number(153, &target_state(Some(70))), Some(10));
    // 相手がまだ届いていない位置（0）は、そのまま 80 差。
    assert_eq!(skin_state_number(153, &target_state(Some(0))), Some(80));
    // ターゲットが無ければ projection があっても None。
    let no_target = SkinDrawState { target_ex_score: None, ..target_state(Some(70)) };
    assert_eq!(skin_state_number(153, &no_target), None);
}

#[test]
fn battle_link_number_153_without_projection_keeps_legacy_formula() {
    let legacy = 80 - legacy_projected_target(150, 50, 100) as i64;
    assert_eq!(legacy, 5);
    assert_eq!(skin_state_number(153, &target_state(None)), Some(legacy));
}

#[test]
fn battle_link_lr2_target_ghost_151_uses_projected_target_when_some() {
    let ghost = |state: &SkinDrawState| skin_state_number(LR2_NUMBER_BASE + 151, state);
    assert_eq!(ghost(&target_state(Some(70))), Some(70));
    assert_eq!(ghost(&target_state(None)), Some(legacy_projected_target(150, 50, 100) as i64));
    assert_eq!(ghost(&target_state(None)), Some(75));
}
