//! docs/battle.md 13.4 D4 / D8 (bmz-player 側)。
//! 期待する表記・種類の並びは仕様（`PlayStart.gauge` と同じ表記）から手で書いています。

use super::*;
use bmz_core::judge::Judge;
use bmz_core::lane::KeyMode;
use bmz_gameplay::gauge::{GaugeAutoShiftMode, GaugeProperty, GaugeState};
use bmz_gameplay::rule::RuleMode;

use crate::screens::play_session::opponent_gauge_state;

/// `GaugeType` の並び（index 0..=8）と、`PlayStart.gauge` / `Tick.gauge_type` の表記。
const SPELLED: [(i32, &str); 9] = [
    (0, "AssistEasy"),
    (1, "Easy"),
    (2, "Normal"),
    (3, "Hard"),
    (4, "ExHard"),
    (5, "Hazard"),
    (6, "Class"),
    (7, "ExClass"),
    (8, "ExHardClass"),
];

fn snapshot_with_gauge_type(index: i32) -> RenderSnapshot {
    RenderSnapshot { gauge_type: index, gauge: 12.5, ..Default::default() }
}

// D8: 送信する `tick` の `gauge_type` は現在のゲージの種類の表記になり、0..=8 のすべてで往復する。
#[test]
fn d8_tick_gauge_type_is_the_current_gauge_type_spelling_for_every_index() {
    for (index, spelled) in SPELLED {
        let tick = tick_from_snapshot(7, &snapshot_with_gauge_type(index));
        assert_eq!(tick.gauge_type.as_deref(), Some(spelled), "index {index}");
        let parsed = gauge_type_from_str(spelled).expect("known spelling");
        assert_eq!(parsed as i32, index, "spelling {spelled} parses back to index {index}");
        assert_eq!(gauge_type_from_index(index), Some(parsed));
    }
}

// D8: 範囲外の種類は読み捨てられ（`gauge_type` は None）、パニックしない。
#[test]
fn d8_out_of_range_gauge_index_gives_no_gauge_type_without_panicking() {
    for index in [-1, 9, 42, i32::MIN, i32::MAX] {
        let tick = tick_from_snapshot(7, &snapshot_with_gauge_type(index));
        assert_eq!(tick.gauge_type, None, "index {index}");
        assert_eq!(gauge_type_from_index(index), None, "index {index}");
    }
}

// D8: 送られた表記は、相手のゲージとして受け取ったときも同じ種類になる（tick → opponent_gauge → 判定スレッド）。
#[test]
fn d8_sent_spelling_reaches_the_gameplay_sample_as_the_same_type() {
    let mut state = LinkState::default();
    state.apply_command(LinkCommand::OpponentBegin {
        name: "p".into(),
        total_notes: 1,
        self_name: None,
    });
    for (index, spelled) in SPELLED {
        let tick = tick_from_snapshot(1, &snapshot_with_gauge_type(index));
        state.apply_command(LinkCommand::OpponentGauge {
            time_us: i64::from(index),
            gauge: 1.0,
            gauge_type: tick.gauge_type.clone(),
        });
        assert_eq!(tick.gauge_type.as_deref(), Some(spelled));
    }
    let mut types = Vec::new();
    assert!(state.deliver_remote(|_, samples| {
        types = samples.iter().map(|sample| sample.gauge_type).collect();
        true
    }));
    let expected: Vec<Option<GaugeType>> = (0..=8).map(gauge_type_from_index).collect();
    assert_eq!(types, expected);
}

fn opponent_gauge(gas: Option<(GaugeAutoShiftMode, GaugeType)>) -> GaugeState {
    opponent_gauge_state(
        gas,
        GaugeType::Hard,
        160.0,
        60,
        GaugeProperty::default(),
        RuleMode::Beatoraja,
        KeyMode::K7,
    )
}

fn drive_empty_upper_gauge(gauge: &mut GaugeState) {
    for _ in 0..60 {
        gauge.apply_judge(Judge::Poor, 1.0);
    }
}

// D4: 相手からゲージが届かないとき、自分と同じGAS設定の手元のゲージは、上位が0になると下位へ移る（0のまま止まらない）。
#[test]
fn d4_remote_opponent_local_gauge_shifts_down_with_player_gas_settings() {
    let mut gauge = opponent_gauge(Some((GaugeAutoShiftMode::HardToGroove, GaugeType::AssistEasy)));
    assert!(gauge.auto_shift);
    assert_eq!(gauge.current().definition.gauge_type, GaugeType::Hard);
    drive_empty_upper_gauge(&mut gauge);
    let current = gauge.current();
    assert_ne!(current.definition.gauge_type, GaugeType::Hard, "must not stay on Hard at 0");
    assert_eq!(current.definition.gauge_type, GaugeType::Normal);
}

// D4: GASがオフの手元のゲージは、0になっても種類が固定のまま。
#[test]
fn d4_with_gas_off_the_local_gauge_stays_on_hard_at_zero() {
    let mut gauge = opponent_gauge(Some((GaugeAutoShiftMode::Off, GaugeType::AssistEasy)));
    assert!(!gauge.auto_shift);
    drive_empty_upper_gauge(&mut gauge);
    assert_eq!(gauge.current().definition.gauge_type, GaugeType::Hard);
    assert_eq!(gauge.current().value, 0.0);
}

// D4: リプレイ・seedの相手（GASの設定を渡さない経路）は、従来どおり固定のゲージで、0で止まる。
#[test]
fn d4_replay_or_seed_opponent_path_has_no_auto_shift() {
    let mut gauge = opponent_gauge(None);
    assert!(!gauge.auto_shift);
    drive_empty_upper_gauge(&mut gauge);
    assert_eq!(gauge.current().definition.gauge_type, GaugeType::Hard);
    assert_eq!(gauge.current().value, 0.0);
}
