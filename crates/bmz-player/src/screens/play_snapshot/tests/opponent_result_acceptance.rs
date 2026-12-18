//! docs/battle.md 13.5 G3 / G4 (bmz-player side): the opponent values the Result reads.
//!
//! G3 covers what can be driven without a window: judgements that arrive after the player's own
//! scoring closed and before the Result capture are in the captured values; a capture is a
//! copy, so judgements that arrive after it are not in it. The runtime loop that refreshes the
//! capture (gameplay_runtime.rs) and the Result entry (result_flow/ending.rs) need a running
//! window and are not driven here.
//!
//! G4 covers the clear lamp the Result shows: the received `opponent_result` wins, otherwise the
//! lamp is derived from the opponent's own values.

use super::*;
use crate::screens::play_session::BattleOpponentOptions;
use bmz_core::clear::ClearType;
use bmz_gameplay::session::RemoteOpponentEvent;

fn remote_opponent_session() -> GameSession {
    let profile = ProfileConfig::new_default("default", "Default", 1);
    build_game_session(
        Arc::new(chart()),
        &profile,
        PlaySessionOptions {
            session_mode: SessionMode::GBattle,
            battle_opponent: Some(BattleOpponentOptions {
                replay_player: None,
                replay_judge_rate_percent: 100,
                gauge: None,
                arrange: ArrangeOption::Normal,
                arrange_2p: ArrangeOption::Normal,
                double_option: DoubleOption::Off,
                arrange_seed: None,
                arrange_seed_2p: None,
                legacy_arrange_seed: false,
                packed_seed: None,
                lr2_seed: None,
                bms_random_choices: None,
                bms_switch_choices: None,
                arrange_pattern: None,
                s_random_scheme: SRandomScheme::default(),
                s_random_scheme_2p: None,
                h_random_threshold_ms: None,
                side_mirror: false,
            }),
            opponent_chart: Some(Arc::new(chart())),
            remote_battle_opponent: true,
            ..PlaySessionOptions::default()
        },
    )
}

/// The one note of `chart()` is Key1 id 1. Judgement of it by the opponent.
fn note_judged(judge: u8, side: u8, delta_us: i64) -> RemoteOpponentEvent {
    RemoteOpponentEvent {
        time_us: 1_000_000,
        lane: Lane::Key1.index() as u8,
        judge,
        side,
        delta_us,
        advances: true,
        note_id: Some(1),
    }
}

fn captured(session: &GameSession) -> bmz_render::snapshot::OpponentRenderSnapshot {
    final_opponent_render_snapshot(session).expect("an opponent is present")
}

fn set_opponent_gauge_full(session: &mut GameSession) {
    // Keep the opponent's gauge at its maximum, so that a lamp is not decided by the gauge.
    session.opponent.independent.as_mut().expect("opponent").gauge.set_initial_value(100.0);
}

#[test]
fn g3_judgements_pushed_before_the_result_capture_are_in_the_captured_values() {
    let mut session = remote_opponent_session();
    assert_eq!(session.opponent.independent.as_ref().unwrap().scored_total_notes, 1);
    session.push_remote_opponent_events(vec![note_judged(0, 0, 0)]);
    // The player's own play has ended: everything pending is applied (docs/battle.md 13.2).
    session.flush_remote_opponent();

    let snapshot = captured(&session);
    assert_eq!(snapshot.past_notes, 1, "the late judgement is included");
    assert_eq!(snapshot.ex_score, 2, "one PGREAT");
    assert_eq!(snapshot.total_notes, 1);
    assert!(snapshot.all_notes_processed);
}

#[test]
fn g3_judgements_pushed_after_the_result_capture_are_not_in_the_captured_values() {
    let mut session = remote_opponent_session();
    session.flush_remote_opponent();
    let at_result = captured(&session);
    assert_eq!(at_result.past_notes, 0);

    // Arrives after the capture: the live values change, the captured copy does not.
    session.push_remote_opponent_events(vec![note_judged(0, 0, 0)]);
    session.flush_remote_opponent();
    assert_eq!(captured(&session).past_notes, 1, "the live values include it");
    assert_eq!(at_result.past_notes, 0, "the captured Result values do not");
    assert_eq!(at_result.ex_score, 0);
    assert!(!at_result.all_notes_processed);
}

#[test]
fn g4_the_received_lamp_is_the_snapshot_clear_lamp_for_0_1_5_and_10() {
    for lamp in [0_u8, 1, 5, 10] {
        let mut session = remote_opponent_session();
        session.set_remote_opponent_clear(Some(lamp));
        assert_eq!(captured(&session).clear_lamp, lamp, "received {lamp}");
    }
}

#[test]
fn g4_the_received_lamp_wins_over_the_lamp_derived_from_the_opponent_values() {
    // All notes processed as MAX by the player's rule, but the opponent sent 0.
    let mut session = remote_opponent_session();
    set_opponent_gauge_full(&mut session);
    session.push_remote_opponent_events(vec![note_judged(0, 0, 0)]);
    session.flush_remote_opponent();
    assert_eq!(captured(&session).clear_lamp, ClearType::Max as u8, "derived MAX first");

    session.set_remote_opponent_clear(Some(0));
    assert_eq!(captured(&session).clear_lamp, 0, "the received lamp wins");
}

#[test]
fn g4_without_a_received_lamp_all_pgreat_gives_max() {
    let mut session = remote_opponent_session();
    set_opponent_gauge_full(&mut session);
    session.push_remote_opponent_events(vec![note_judged(0, 1, -10_000)]);
    session.flush_remote_opponent();
    let snapshot = captured(&session);
    assert_eq!(snapshot.clear_lamp, ClearType::Max as u8);
    assert_eq!(snapshot.combo_break, 0);
}

#[test]
fn g4_without_a_received_lamp_a_break_with_all_notes_processed_gives_the_gauge_lamp() {
    // A BAD breaks the combo: no FULL COMBO and above, the gauge type's lamp (NORMAL here).
    let mut session = remote_opponent_session();
    set_opponent_gauge_full(&mut session);
    session.push_remote_opponent_events(vec![note_judged(3, 2, 40_000)]);
    session.flush_remote_opponent();
    let snapshot = captured(&session);
    assert_eq!(snapshot.clear_lamp, ClearType::Normal as u8);
    assert_eq!(snapshot.combo_break, 1);
}

#[test]
fn g4_without_a_received_lamp_an_unprocessed_opponent_has_no_lamp() {
    let mut session = remote_opponent_session();
    set_opponent_gauge_full(&mut session);
    let snapshot = captured(&session);
    assert_eq!(snapshot.clear_lamp, ClearType::NoPlay as u8);
    assert!(!snapshot.all_notes_processed);
}
