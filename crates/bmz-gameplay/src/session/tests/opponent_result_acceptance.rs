//! docs/battle.md 13.5 G2 / G3 (gameplay side) / G4 (derived lamp) acceptance checks for the
//! `Remote` opponent. Expected values are computed by hand from the judgement definitions and
//! written in the comments; they are not read back from the implementation.
//!
//! Wire conventions (docs/battle.md 11.4): judge 0 PGREAT, 1 GREAT, 2 GOOD, 3 BAD, 4 POOR,
//! 5 empty POOR. side 0 = exactly on time (delta 0), 1 = FAST (delta < 0), 2 = SLOW (delta > 0).
//! Timing point of a judged note is `-delta` (docs/battle.md 13.5, same as the result's TIMING).

use super::*;
use crate::score::{JudgeCounts, ScoreState};
use crate::session::opponent::derived_opponent_clear;
use bmz_core::clear::{ClearType, GaugeType};

/// 7K. Key1 has ids 1..=count, one per second, starting at `offset_us`.
fn key1_chart(count: u32, offset_us: i64) -> PlayableChart {
    let mut chart = chart_with_keysound();
    chart.lane_notes = std::array::from_fn(|_| Vec::new());
    for id in 1..=count {
        chart.lane_notes[Lane::Key1.index()].push(NoteEvent {
            id: NoteId(id),
            lane: Lane::Key1,
            kind: NoteKind::Tap,
            tick: ChartTick(0),
            time: TimeUs(offset_us + i64::from(id) * 1_000_000),
            sound: None,
            layered_sounds: Vec::new(),
            damage: None,
        });
    }
    chart.total_notes = count;
    chart.end_time = TimeUs(offset_us + i64::from(count) * 1_000_000);
    chart
}

/// The player's own chart is far in the future so that its play does not end by itself.
const FAR_PRIMARY_US: i64 = 100_000_000;

fn remote_session_with(count: u32, gauge: GaugeState, primary_offset_us: i64) -> GameSession {
    let opponent_chart = Arc::new(key1_chart(count, 0));
    let window = JudgeWindow::symmetric(16_000, 40_000, 80_000, 120_000, 500_000, 200_000);
    let mut session = session_with_autoplay(key1_chart(count, primary_offset_us));
    session.autoplay = None;
    session.opponent.independent = Some(BattleOpponentSession {
        conditional: Default::default(),
        chart: Arc::clone(&opponent_chart),
        key_mode: opponent_chart.metadata.key_mode,
        scored_total_notes: count,
        judge: JudgeEngine::new(window).with_chart_index(Arc::clone(&opponent_chart)),
        base_judge_windows: JudgeWindows::uniform(window),
        rule_mode: RuleMode::Beatoraja,
        score: ScoreState::default(),
        gauge,
        replay_player: None,
        replay_judge_rate_percent: 100,
        autoplay: None,
        display_uses_primary_arrangement: false,
        publish_display_judgements: true,
        gauge_increase_started_at: None,
        gauge_max_started_at: None,
        full_combo_started_at: None,
        lane_keyon_started_at: Default::default(),
        lane_key_hold: Default::default(),
        lane_hcn_timer: Default::default(),
        last_hcn_gauge_at: None,
    });
    session.opponent.remote = Some(Default::default());
    session
}

fn at(session: &mut GameSession, time_us: i64) {
    session.audio_clock =
        AudioClock::with_position(48_000, 0, time_us, Arc::new(AtomicU64::new(0)), true);
    advance_session_frame(session, &mut TestAudio::default());
}

fn opponent_score(session: &GameSession) -> &ScoreState {
    &session.opponent.independent.as_ref().expect("opponent").score
}

fn event(
    time_us: i64,
    lane: Lane,
    judge: u8,
    side: u8,
    delta_us: i64,
    note_id: Option<u32>,
) -> RemoteOpponentEvent {
    let empty = judge == 5;
    RemoteOpponentEvent {
        time_us,
        lane: lane.index() as u8,
        judge,
        side,
        delta_us,
        advances: !empty && note_id.is_some(),
        note_id: if empty { None } else { note_id },
    }
}

/// The hand-built judgement list of G2 (8 advancing notes, ids 1..=8, plus two empty POORs).
/// Every event is due at its note's second. The order of arrival is shuffled on purpose.
///
/// | id | judge        | side | delta_us | FAST/SLOW | timing point (-delta, ms) |
/// |----|--------------|------|----------|-----------|---------------------------|
/// | 1  | PGREAT exact | 0    | 0        | (FAST)    | 0                         |
/// | 2  | PGREAT       | 1    | -10000   | FAST      | +10                       |
/// | 3  | PGREAT       | 2    | +20000   | SLOW      | -20                       |
/// | 4  | GREAT        | 1    | -5000    | FAST      | +5                        |
/// | 5  | GREAT        | 2    | +15000   | SLOW      | -15                       |
/// | 6  | GOOD         | 1    | -30000   | FAST      | +30                       |
/// | 7  | BAD          | 2    | +40000   | SLOW      | -40                       |
/// | 8  | POOR (miss)  | 1    | -100000  | FAST      | +100                      |
/// | -  | empty POOR   | 1    | -2000    | FAST      | (not a note, no timing)   |
/// | -  | empty POOR   | 2    | +3000    | SLOW      | (not a note, no timing)   |
fn g2_events() -> Vec<RemoteOpponentEvent> {
    let at_note = |id: u32| i64::from(id) * 1_000_000;
    let events = vec![
        event(at_note(8), Lane::Key1, 4, 1, -100_000, Some(8)),
        event(at_note(1), Lane::Key1, 0, 0, 0, Some(1)),
        event(at_note(6), Lane::Key1, 2, 1, -30_000, Some(6)),
        event(at_note(3), Lane::Key1, 0, 2, 20_000, Some(3)),
        event(at_note(7), Lane::Key1, 3, 2, 40_000, Some(7)),
        event(at_note(2), Lane::Key1, 0, 1, -10_000, Some(2)),
        event(at_note(4), Lane::Key1, 1, 1, -5_000, Some(4)),
        event(at_note(5), Lane::Key1, 1, 2, 15_000, Some(5)),
        event(1_500_000, Lane::Key1, 5, 1, -2_000, None),
        event(2_500_000, Lane::Key1, 5, 2, 3_000, None),
    ];
    events
}

/// Hand-computed values for G2 (see the table in `g2_events`).
mod expected_g2 {
    /// PGREAT FAST (exact counts as FAST in the judge counts, PGREAT is not in the 20301 sum).
    pub const FAST_PGREAT: u32 = 2;
    pub const SLOW_PGREAT: u32 = 1;
    /// Player's FAST sum (ref 423): GREAT 1 (id 4) + GOOD 1 (id 6) + POOR 1 (id 8) + empty POOR 1;
    /// BAD FAST is 0 and PGREAT is excluded.
    pub const FAST_SUM: u32 = 4;
    /// Player's SLOW sum (ref 424): GREAT 1 (id 5) + BAD 1 (id 7) + empty POOR 1;
    /// GOOD and POOR SLOW are 0 and PGREAT is excluded.
    pub const SLOW_SUM: u32 = 3;
    /// Eight timing points in ms: 0 + 10 - 20 + 5 - 15 + 30 - 40 + 100 = 70; average 70 / 8 = 8.75.
    pub const TIMING_AVERAGE_MS: f64 = 8.75;
    /// Population variance: (0 + 100 + 400 + 25 + 225 + 900 + 1600 + 10000) / 8 - 8.75^2 = 1579.6875.
    pub const TIMING_VARIANCE_MS2: f64 = 1579.6875;
    /// BAD + POOR (advancing or not, excluding empty POOR): BAD slow (id 7) + POOR fast (id 8).
    pub const COMBO_BREAK: u32 = 2;
    /// Both empty POORs (FAST and SLOW).
    pub const EMPTY_POOR: u32 = 2;
    pub const PAST_NOTES: u32 = 8;
}

fn apply_g2(session: &mut GameSession) {
    session.push_remote_opponent_events(g2_events());
    at(session, 9_000_000);
}

#[test]
fn g2_judge_counts_split_fast_and_slow_as_hand_computed() {
    let mut session =
        remote_session_with(8, GaugeState::new(GaugeType::Normal, 160.0, 8), FAR_PRIMARY_US);
    apply_g2(&mut session);
    let score = opponent_score(&session);
    let j = &score.judges;
    assert_eq!(score.past_notes, expected_g2::PAST_NOTES);
    assert_eq!(j.fast_pgreat, expected_g2::FAST_PGREAT, "exact PGREAT (delta 0) counts as FAST");
    assert_eq!(j.slow_pgreat, expected_g2::SLOW_PGREAT);
    assert_eq!((j.fast_great, j.slow_great), (1, 1));
    assert_eq!((j.fast_good, j.slow_good), (1, 0));
    assert_eq!((j.fast_bad, j.slow_bad), (0, 1));
    assert_eq!((j.fast_poor, j.slow_poor), (1, 0), "the missed POOR at id 8 is FAST");
    assert_eq!((j.fast_empty_poor, j.slow_empty_poor), (1, 1));
}

#[test]
fn g2_fast_and_slow_sums_exclude_pgreat_like_player_refs_423_424() {
    let mut session =
        remote_session_with(8, GaugeState::new(GaugeType::Normal, 160.0, 8), FAR_PRIMARY_US);
    apply_g2(&mut session);
    let j = &opponent_score(&session).judges;
    // Same definition as bmz-render `fast_total()` / `slow_total()` (refs 423 / 424).
    let fast_total = j.fast_great + j.fast_good + j.fast_bad + j.fast_poor + j.fast_empty_poor;
    let slow_total = j.slow_great + j.slow_good + j.slow_bad + j.slow_poor + j.slow_empty_poor;
    assert_eq!(fast_total, expected_g2::FAST_SUM);
    assert_eq!(slow_total, expected_g2::SLOW_SUM);
    assert_eq!(fast_total + slow_total, 7, "PGREAT (3) is not part of the two sums");
}

#[test]
fn g2_timing_average_and_population_stddev_match_hand_computation() {
    let mut session =
        remote_session_with(8, GaugeState::new(GaugeType::Normal, 160.0, 8), FAR_PRIMARY_US);
    apply_g2(&mut session);
    let display = session.opponent.display_state(8).expect("opponent display");
    let timing = display.timing.expect("remote opponent has timing statistics");
    assert!(
        (f64::from(timing.average_ms) - expected_g2::TIMING_AVERAGE_MS).abs() < 1e-3,
        "average {} vs {}",
        timing.average_ms,
        expected_g2::TIMING_AVERAGE_MS
    );
    let stddev = expected_g2::TIMING_VARIANCE_MS2.sqrt();
    assert!(
        (f64::from(timing.stddev_ms) - stddev).abs() < 1e-3,
        "stddev {} vs {}",
        timing.stddev_ms,
        stddev
    );
}

#[test]
fn g2_timing_ignores_empty_poor_events() {
    // Only the two empty POORs (no note id): no timing points at all.
    let mut session =
        remote_session_with(8, GaugeState::new(GaugeType::Normal, 160.0, 8), FAR_PRIMARY_US);
    session.push_remote_opponent_events(vec![
        event(1_500_000, Lane::Key1, 5, 1, -2_000, None),
        event(2_500_000, Lane::Key1, 5, 2, 3_000, None),
    ]);
    at(&mut session, 3_000_000);
    let display = session.opponent.display_state(8).expect("opponent display");
    assert!(display.timing.is_none(), "empty POORs must not produce timing statistics");
    assert_eq!(opponent_score(&session).judges.fast_empty_poor, 1);
    assert_eq!(opponent_score(&session).judges.slow_empty_poor, 1);
}

#[test]
fn g2_combo_break_and_empty_poor_counts_match_hand_computation() {
    let mut session =
        remote_session_with(8, GaugeState::new(GaugeType::Normal, 160.0, 8), FAR_PRIMARY_US);
    apply_g2(&mut session);
    let score = opponent_score(&session);
    assert_eq!(score.cb(), expected_g2::COMBO_BREAK, "BAD + POOR (empty POOR excluded)");
    assert_eq!(
        score.judges.fast_empty_poor + score.judges.slow_empty_poor,
        expected_g2::EMPTY_POOR
    );
    assert_eq!(score.bp(), expected_g2::COMBO_BREAK + expected_g2::EMPTY_POOR);
}

// G3 (gameplay half): after the player's own play closes scoring, the judgements and gauge
// samples that arrive are applied at the next frame, whatever their chart time. An event that
// arrives after the Result has been captured is covered at the bmz-player level.
#[test]
fn g3_events_pushed_after_scoring_closed_are_included_at_the_next_frame() {
    // The player's own chart ends at 4 s, so its play closes by itself after that.
    let mut session = remote_session_with(4, GaugeState::new(GaugeType::Normal, 160.0, 4), 0);
    at(&mut session, 10_000_000);
    assert!(session.scoring_closed_at.is_some(), "the player's own play has closed scoring");
    assert_eq!(opponent_score(&session).past_notes, 0, "no opponent event was pushed yet");

    // Arrive after closing, with chart times far in the future.
    session.push_remote_opponent_events(vec![
        event(90_000_000, Lane::Key1, 1, 1, -5_000, Some(2)),
        event(80_000_000, Lane::Key1, 0, 2, 4_000, Some(1)),
        event(95_000_000, Lane::Key1, 3, 2, 8_000, Some(3)),
    ]);
    at(&mut session, 10_500_000);
    let score = opponent_score(&session);
    assert_eq!(score.past_notes, 3, "all late events are applied at the next frame");
    assert_eq!(score.judges.fast_great, 1);
    assert_eq!(score.judges.slow_pgreat, 1);
    assert_eq!(score.judges.slow_bad, 1);
    assert_eq!(score.cb(), 1);
    assert!(session.opponent.remote.as_ref().unwrap().pending_len() == 0);
}

#[test]
fn g3_gauge_samples_pushed_after_scoring_closed_are_applied_at_the_next_frame() {
    use crate::session::opponent::RemoteGaugeSample;
    let mut session = remote_session_with(4, GaugeState::new(GaugeType::Normal, 160.0, 4), 0);
    at(&mut session, 10_000_000);
    session.push_remote_opponent_gauges(vec![RemoteGaugeSample {
        time_us: 90_000_000,
        gauge: 33.0,
        gauge_type: Some(GaugeType::Easy),
    }]);
    at(&mut session, 10_500_000);
    let display = session.opponent.display_state(4).expect("opponent display");
    assert_eq!(display.gauge.current().definition.gauge_type, GaugeType::Easy);
    assert_eq!(display.gauge.current().value, 33.0);
}

/// `derived` for a score / gauge pair, with `past_notes` and `combo` set by the caller.
fn lamp(score: &ScoreState, gauge: &GaugeState, total: u32) -> ClearType {
    derived_opponent_clear(score, gauge, total)
}

/// A gauge of `gauge_type` with its value set to `value` (no judgements applied).
fn gauge_at(gauge_type: GaugeType, value: f32, total: u32) -> GaugeState {
    let mut gauge = GaugeState::new(gauge_type, 160.0, total);
    gauge.set_initial_value(value);
    gauge
}

fn border_of(gauge_type: GaugeType) -> f32 {
    GaugeState::new(gauge_type, 160.0, 4).current().definition.border
}

/// A score where every one of `total` notes was judged and none broke the combo, with
/// `pgreat` / `great` / `good` counts (all FAST, so timing does not matter here).
fn clean_score(total: u32, pgreat: u32, great: u32, good: u32) -> ScoreState {
    assert_eq!(pgreat + great + good, total);
    ScoreState {
        judges: JudgeCounts {
            fast_pgreat: pgreat,
            fast_great: great,
            fast_good: good,
            ..Default::default()
        },
        combo: total,
        max_combo: total,
        past_notes: total,
        ..Default::default()
    }
}

// G4: the clear lamp the opponent sent wins over the derived one, for 0 / 1 / 5 / 10 alike.
#[test]
fn g4_received_clear_lamp_wins_over_the_derived_lamp() {
    for received in [0_u8, 1, 5, 10] {
        // Derived would be NoPlay (0) here: no note was processed.
        let mut session =
            remote_session_with(4, GaugeState::new(GaugeType::Normal, 160.0, 4), FAR_PRIMARY_US);
        session.set_remote_opponent_clear(Some(received));
        let display = session.opponent.display_state(4).expect("opponent display");
        assert_eq!(display.clear_lamp(), received, "received lamp {received}");
    }
}

#[test]
fn g4_received_clear_lamp_wins_even_when_the_derived_lamp_is_different() {
    // Every note is processed as MAX by the player's rule, but the opponent sent 0 (NO PLAY).
    let mut session =
        remote_session_with(4, GaugeState::new(GaugeType::Normal, 160.0, 4), FAR_PRIMARY_US);
    let opponent = session.opponent.independent.as_mut().expect("opponent");
    opponent.score = clean_score(4, 4, 0, 0);
    opponent.gauge = gauge_at(GaugeType::Normal, border_of(GaugeType::Normal).max(1.0), 4);
    assert_eq!(lamp(&opponent.score, &opponent.gauge, 4), ClearType::Max);
    session.set_remote_opponent_clear(Some(0));
    let display = session.opponent.display_state(4).expect("opponent display");
    assert_eq!(display.clear_lamp(), 0);
}

#[test]
fn g4_without_a_received_lamp_the_derived_lamp_is_used() {
    let mut session =
        remote_session_with(4, GaugeState::new(GaugeType::Normal, 160.0, 4), FAR_PRIMARY_US);
    let opponent = session.opponent.independent.as_mut().expect("opponent");
    opponent.score = clean_score(4, 4, 0, 0);
    opponent.gauge = gauge_at(GaugeType::Normal, border_of(GaugeType::Normal).max(1.0), 4);
    let display = session.opponent.display_state(4).expect("opponent display");
    assert_eq!(display.clear_lamp(), ClearType::Max as u8);
}

#[test]
fn g4_derived_clear_lamp_is_the_gauge_type_lamp_when_all_notes_are_processed_and_qualified() {
    // Easy, Normal (Groove), Hard, ExHard: a qualified gauge with a combo break (BAD).
    let cases = [
        (GaugeType::Easy, ClearType::Easy),
        (GaugeType::Normal, ClearType::Normal),
        (GaugeType::Hard, ClearType::Hard),
        (GaugeType::ExHard, ClearType::ExHard),
    ];
    for (gauge_type, expected) in cases {
        let qualified = border_of(gauge_type).max(1.0);
        let gauge = gauge_at(gauge_type, qualified, 4);
        let score = ScoreState {
            judges: JudgeCounts { slow_bad: 1, fast_great: 3, ..Default::default() },
            combo: 3,
            max_combo: 3,
            past_notes: 4,
            ..Default::default()
        };
        assert!(gauge.current().is_qualified(), "{gauge_type:?} at its border qualifies");
        assert_eq!(lamp(&score, &gauge, 4), expected, "{gauge_type:?}");
        assert_eq!(
            lamp(&score, &gauge, 4),
            crate::score::compute_clear_type(false, &score, &gauge),
            "the derived lamp is the player's own rule for the same inputs"
        );
    }
}

#[test]
fn g4_all_processed_but_gauge_at_zero_or_below_border_is_failed() {
    for gauge_type in [GaugeType::Easy, GaugeType::Normal, GaugeType::Hard, GaugeType::ExHard] {
        let score = ScoreState {
            judges: JudgeCounts { fast_great: 2, slow_bad: 2, ..Default::default() },
            combo: 2,
            max_combo: 2,
            past_notes: 4,
            ..Default::default()
        };
        let at_zero = gauge_at(gauge_type, 0.0, 4);
        assert_eq!(lamp(&score, &at_zero, 4), ClearType::Failed, "{gauge_type:?} at 0");
        let border = border_of(gauge_type);
        if border >= 1.0 {
            let below = gauge_at(gauge_type, border - 1.0, 4);
            assert_eq!(lamp(&score, &below, 4), ClearType::Failed, "{gauge_type:?} below border");
        }
    }
}

#[test]
fn g4_all_pgreat_is_max_all_with_great_is_perfect_and_good_is_full_combo() {
    let gauge = gauge_at(GaugeType::Normal, border_of(GaugeType::Normal).max(1.0), 4);
    assert_eq!(lamp(&clean_score(4, 4, 0, 0), &gauge, 4), ClearType::Max);
    assert_eq!(lamp(&clean_score(4, 3, 1, 0), &gauge, 4), ClearType::Perfect);
    assert_eq!(lamp(&clean_score(4, 3, 0, 1), &gauge, 4), ClearType::FullCombo);
    for score in [clean_score(4, 4, 0, 0), clean_score(4, 3, 1, 0), clean_score(4, 3, 0, 1)] {
        assert_eq!(
            lamp(&score, &gauge, 4),
            crate::score::compute_clear_type(false, &score, &gauge),
            "same as the player's rule"
        );
    }
}

#[test]
fn g4_not_all_notes_processed_is_no_play_whatever_the_gauge() {
    let gauge = gauge_at(GaugeType::Easy, 100.0, 4);
    let partial = ScoreState {
        judges: JudgeCounts { fast_pgreat: 3, ..Default::default() },
        combo: 3,
        max_combo: 3,
        past_notes: 3,
        ..Default::default()
    };
    assert_eq!(lamp(&partial, &gauge, 4), ClearType::NoPlay);
    assert_eq!(ClearType::NoPlay as u8, 0);
}

#[test]
fn g4_session_derived_lamp_reads_the_processed_opponent_through_display_state() {
    // 8 notes, all processed by the opponent's events (G2 list); no lamp received.
    let mut session =
        remote_session_with(8, GaugeState::new(GaugeType::Normal, 160.0, 8), FAR_PRIMARY_US);
    apply_g2(&mut session);
    let display = session.opponent.display_state(8).expect("opponent display");
    assert!(display.all_notes_processed());
    // Combo breaks exist, so the lamp is the gauge type's lamp, never FULL COMBO and above.
    let expected = lamp(display.score, display.gauge, 8) as u8;
    assert_eq!(display.clear_lamp(), expected);
    assert!(display.clear_lamp() <= ClearType::ExHard as u8, "broken combo cannot be FC+");
}
