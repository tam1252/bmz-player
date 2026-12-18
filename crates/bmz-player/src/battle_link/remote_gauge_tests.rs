//! docs/battle.md 13.1: gauge samples and the sent gauge type.

use super::*;
use bmz_gameplay::gauge::{GaugeAutoShiftMode, GaugeProperty};
use bmz_gameplay::rule::RuleMode;

fn gauge_command(time_us: i64, gauge: f32, gauge_type: Option<&str>) -> LinkCommand {
    LinkCommand::OpponentGauge { time_us, gauge, gauge_type: gauge_type.map(str::to_string) }
}

#[test]
fn battle_link_gauge_type_names_round_trip() {
    for index in 0..=8 {
        let gauge_type = gauge_type_from_index(index).unwrap();
        assert_eq!(gauge_type as i32, index);
        assert_eq!(gauge_type_from_str(gauge_type.as_str()), Some(gauge_type));
    }
    assert_eq!(gauge_type_from_index(-1), None);
    assert_eq!(gauge_type_from_index(9), None);
    assert_eq!(gauge_type_from_str("Nope"), None);
    assert_eq!(gauge_type_from_str("easy"), None);
}

#[test]
fn battle_link_tick_carries_the_current_gauge_type() {
    let snapshot =
        RenderSnapshot { gauge_type: GaugeType::Easy as i32, gauge: 42.0, ..Default::default() };
    let tick = tick_from_snapshot(3, &snapshot);
    assert_eq!(tick.gauge_type.as_deref(), Some("Easy"));
    assert_eq!(tick.gauge, 42.0);
    let snapshot = RenderSnapshot { gauge_type: 99, ..Default::default() };
    assert_eq!(tick_from_snapshot(3, &snapshot).gauge_type, None);
}

#[test]
fn battle_link_gauges_are_kept_since_begin_and_delivered_with_events() {
    let mut state = LinkState::default();
    state.apply_command(LinkCommand::OpponentBegin {
        name: "p".into(),
        total_notes: 3,
        self_name: None,
    });
    state.apply_command(gauge_command(1, 50.0, Some("Easy")));
    state.apply_command(gauge_command(2, 60.0, Some("Bogus")));
    assert_eq!(state.opponent_gauges.len(), 2);

    // Rejected: nothing advances, the same content is offered again.
    assert!(!state.deliver_remote(|d, g| {
        assert!(d.clear && d.events.is_empty());
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].gauge_type, Some(GaugeType::Easy));
        assert_eq!(g[1].gauge_type, None);
        false
    }));
    assert!(state.deliver_remote(|d, g| d.clear && g.len() == 2));
    assert_eq!(state.opponent_gauges.delivered(), 2);
    assert!(!state.deliver_remote(|_, _| panic!("nothing new")));

    state.apply_command(gauge_command(3, 70.0, Some("Easy")));
    assert!(state.deliver_remote(|d, g| !d.clear && g.len() == 1 && g[0].time_us == 3));

    // A new play starts again from the first sample, without clearing.
    state.restart_remote_delivery();
    assert!(state.deliver_remote(|d, g| !d.clear && g.len() == 3));

    // opponent_begin / opponent_end drop the held samples and clear the queue once.
    state.apply_command(LinkCommand::OpponentBegin {
        name: "p".into(),
        total_notes: 3,
        self_name: None,
    });
    assert!(state.opponent_gauges.is_empty());
    assert!(state.deliver_remote(|d, g| d.clear && g.is_empty()));
    state.apply_command(gauge_command(1, 10.0, Some("Easy")));
    state.apply_command(LinkCommand::OpponentEnd);
    assert!(state.opponent_gauges.is_empty());
}

#[test]
fn battle_link_gauge_buffer_is_capped() {
    let mut state = LinkState::default();
    for time in 0..(OPPONENT_GAUGE_CAP as i64 + 10) {
        state.apply_command(gauge_command(time, 1.0, Some("Easy")));
    }
    assert_eq!(state.opponent_gauges.len(), OPPONENT_GAUGE_CAP);
}

#[test]
fn battle_link_remote_opponent_gauge_follows_the_player_gas_settings() {
    use crate::screens::play_session::opponent_gauge_state;
    let gas = (GaugeAutoShiftMode::HardToGroove, GaugeType::AssistEasy);
    let make = |gas| {
        opponent_gauge_state(
            gas,
            GaugeType::Hard,
            160.0,
            100,
            GaugeProperty::default(),
            RuleMode::Beatoraja,
            KeyMode::K7,
        )
    };
    let shifting = make(Some(gas));
    assert!(shifting.auto_shift);
    assert_eq!(shifting.auto_shift_mode, GaugeAutoShiftMode::HardToGroove);
    let fixed = make(None);
    assert!(!fixed.auto_shift);
    let off = make(Some((GaugeAutoShiftMode::Off, GaugeType::AssistEasy)));
    assert!(!off.auto_shift);
}

#[test]
fn battle_link_opponent_result_is_kept_delivered_and_invalidated() {
    let mut state = LinkState::default();
    state.apply_command(LinkCommand::OpponentBegin {
        name: "p".into(),
        total_notes: 3,
        self_name: None,
    });
    assert!(state.deliver_remote(|d, _| d.clear && d.opponent_clear.is_none()));
    state.apply_command(LinkCommand::OpponentResult { clear: 5, seat: None });
    assert_eq!(state.opponent_clear.value(), Some(5));
    // Rejected: offered again; accepted: not repeated.
    assert!(!state.deliver_remote(|d, _| {
        assert_eq!(d.opponent_clear, Some(5));
        false
    }));
    assert!(state.deliver_remote(|d, _| d.opponent_clear == Some(5)));
    assert!(!state.deliver_remote(|_, _| panic!("already delivered")));
    // A new play of the own side hands it over again.
    state.restart_remote_delivery();
    assert!(state.deliver_remote(|d, _| d.opponent_clear == Some(5)));
    // Out-of-range values are clamped.
    state.apply_command(LinkCommand::OpponentResult { clear: 99, seat: None });
    assert_eq!(state.opponent_clear.value(), Some(10));
    // opponent_begin (the opponent's quick retry) and opponent_end invalidate it.
    state.apply_command(LinkCommand::OpponentBegin {
        name: "p".into(),
        total_notes: 3,
        self_name: None,
    });
    assert_eq!(state.opponent_clear.value(), None);
    state.apply_command(LinkCommand::OpponentResult { clear: 4, seat: None });
    state.apply_command(LinkCommand::OpponentEnd);
    assert_eq!(state.opponent_clear.value(), None);
}
