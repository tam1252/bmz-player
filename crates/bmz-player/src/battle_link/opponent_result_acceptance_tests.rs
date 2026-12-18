//! docs/battle.md 13.5 G1 (bmz-player side): `opponent_result` is kept after `opponent_begin`,
//! handed over once, and a result of an earlier opponent play is never replayed after a new
//! `opponent_begin` (the opponent started another play).

use super::*;
use bms_battle_proto::LinkCommand;

fn begin(state: &mut LinkState, name: &str) {
    state.apply_command(LinkCommand::OpponentBegin {
        name: name.into(),
        total_notes: 3,
        self_name: None,
    });
}

/// One hand-over attempt that accepts whatever is offered. Returns the lamp that was offered
/// (`None` if the hand-over had no lamp, or if nothing was pending at all).
fn hand_over(state: &mut LinkState) -> (bool, Option<u8>) {
    let mut offered = None;
    let pending = state.deliver_remote(|delivery, _| {
        offered = delivery.opponent_clear;
        true
    });
    (pending, offered)
}

#[test]
fn g1_the_peer_lamp_is_handed_over_once_for_every_lamp_value() {
    for lamp in [0_u8, 1, 5, 10] {
        let mut state = LinkState::default();
        begin(&mut state, "peer");
        state.apply_command(LinkCommand::OpponentResult { clear: lamp, seat: None });

        assert_eq!(hand_over(&mut state), (true, Some(lamp)), "lamp {lamp} reaches the session");
        assert!(
            !state.deliver_remote(|_, _| panic!("lamp {lamp} must not be handed over twice")),
            "nothing is pending after the hand-over"
        );
    }
}

#[test]
fn g1_a_result_of_an_earlier_play_is_not_replayed_after_a_new_opponent_begin() {
    let mut state = LinkState::default();
    begin(&mut state, "peer");
    state.apply_command(LinkCommand::OpponentResult { clear: 5, seat: None });
    assert_eq!(hand_over(&mut state), (true, Some(5)));

    // The opponent starts another play (opponent_begin is sent again). Hand-overs may still
    // happen (the held events are cleared on the judge side), but the old lamp is never offered.
    begin(&mut state, "peer");
    assert_eq!(state.opponent_clear.value(), None);
    let (_, offered) = hand_over(&mut state);
    assert_eq!(offered, None, "a stale opponent_result must not be replayed");
    assert_eq!(hand_over(&mut state), (false, None), "nothing else is pending");
}

#[test]
fn g1_an_undelivered_result_of_an_earlier_play_is_dropped_by_a_new_opponent_begin() {
    let mut state = LinkState::default();
    begin(&mut state, "peer");
    // The result arrives, but it is not handed over before the next play begins.
    state.apply_command(LinkCommand::OpponentResult { clear: 8, seat: None });
    begin(&mut state, "peer");
    let (_, offered) = hand_over(&mut state);
    assert_eq!(offered, None, "the stale lamp 8 was dropped with the earlier opponent_begin");

    // The new play's own result is handed over normally.
    state.apply_command(LinkCommand::OpponentResult { clear: 2, seat: None });
    assert_eq!(hand_over(&mut state), (true, Some(2)));
}

#[test]
fn g1_opponent_end_also_drops_the_received_lamp() {
    let mut state = LinkState::default();
    begin(&mut state, "peer");
    state.apply_command(LinkCommand::OpponentResult { clear: 9, seat: None });
    state.apply_command(LinkCommand::OpponentEnd);
    assert_eq!(state.opponent_clear.value(), None);
    let (_, offered) = hand_over(&mut state);
    assert_eq!(offered, None, "the lamp 9 was dropped with opponent_end");
}
