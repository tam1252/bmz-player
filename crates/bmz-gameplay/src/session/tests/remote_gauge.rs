//! Remote opponent gauge samples and the final flush (docs/battle.md 13.1 / 13.2).

use super::*;
use bmz_core::clear::GaugeType;

fn remote_chart() -> PlayableChart {
    let mut chart = chart_with_keysound();
    chart.lane_notes[Lane::Key1.index()][0].time = TimeUs(1_000_000);
    chart.total_notes = 1;
    chart.end_time = TimeUs(1_000_000);
    chart
}

fn remote_session_with_gauge(gauge: GaugeState) -> GameSession {
    let primary = remote_chart();
    let opponent_chart = Arc::new(remote_chart());
    let window = JudgeWindow::symmetric(16_000, 40_000, 80_000, 120_000, 500_000, 200_000);
    let mut session = session_with_autoplay(primary);
    session.autoplay = None;
    session.opponent.independent = Some(BattleOpponentSession {
        conditional: Default::default(),
        chart: Arc::clone(&opponent_chart),
        key_mode: opponent_chart.metadata.key_mode,
        scored_total_notes: 1,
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

fn remote_session() -> GameSession {
    remote_session_with_gauge(GaugeState::new(GaugeType::Normal, 160.0, 1))
}

fn sample(time_us: i64, gauge: f32, gauge_type: Option<GaugeType>) -> RemoteGaugeSample {
    RemoteGaugeSample { time_us, gauge, gauge_type }
}

fn at(session: &mut GameSession, time_us: i64) {
    session.audio_clock =
        AudioClock::with_position(48_000, 0, time_us, Arc::new(AtomicU64::new(0)), true);
    advance_session_frame(session, &mut TestAudio::default());
}

fn shown(session: &GameSession) -> (GaugeType, f32, f32) {
    let display = session.opponent.display_state(1).unwrap();
    let current = display.gauge.current();
    (current.definition.gauge_type, current.value, current.definition.max)
}

#[test]
fn gauge_sample_is_adopted_only_when_chart_time_arrives() {
    let mut session = remote_session();
    session.push_remote_opponent_gauges(vec![
        sample(2_000_000, 70.0, Some(GaugeType::Easy)),
        sample(1_000_000, 55.0, Some(GaugeType::Easy)),
    ]);
    at(&mut session, 500_000);
    assert!(session.opponent.remote.as_ref().unwrap().display_gauge().is_none());
    assert_eq!(shown(&session).0, GaugeType::Normal);

    at(&mut session, 1_000_000);
    let (gauge_type, value, _) = shown(&session);
    assert_eq!((gauge_type, value), (GaugeType::Easy, 55.0));

    at(&mut session, 2_000_000);
    assert_eq!(shown(&session).1, 70.0);
}

#[test]
fn newest_due_sample_wins_and_invalid_ones_are_ignored() {
    let mut session = remote_session();
    session.push_remote_opponent_gauges(vec![
        sample(0, f32::NAN, Some(GaugeType::Hard)),
        sample(0, -1.0, Some(GaugeType::Hard)),
        sample(0, 1_000.0, Some(GaugeType::Hard)),
        sample(0, 50.0, None),
    ]);
    at(&mut session, 100_000);
    assert!(session.opponent.remote.as_ref().unwrap().display_gauge().is_none());
    assert_eq!(shown(&session).0, GaugeType::Normal);

    session.push_remote_opponent_gauges(vec![
        sample(100_000, 40.0, Some(GaugeType::Hard)),
        sample(200_000, f32::INFINITY, Some(GaugeType::Hard)),
    ]);
    at(&mut session, 300_000);
    assert_eq!(shown(&session), (GaugeType::Hard, 40.0, 100.0));
}

#[test]
fn local_gauge_with_gas_shifts_down_when_the_upper_gauge_is_empty() {
    let gauge = GaugeState::new_with_auto_shift(GaugeType::Hard, bmz_gameplay_gas_mode(), 160.0, 1);
    let mut session = remote_session_with_gauge(gauge);
    let events = (0..200)
        .map(|_| RemoteOpponentEvent {
            time_us: 0,
            lane: Lane::Key3.index() as u8,
            judge: 5,
            side: 0,
            delta_us: 0,
            advances: false,
            note_id: None,
        })
        .collect();
    session.push_remote_opponent_events(events);
    at(&mut session, 100_000);
    assert_ne!(shown(&session).0, GaugeType::Hard);
    assert!(session.opponent.remote.as_ref().unwrap().display_gauge().is_none());
}

fn bmz_gameplay_gas_mode() -> crate::gauge::GaugeAutoShiftMode {
    crate::gauge::GaugeAutoShiftMode::HardToGroove
}

#[test]
fn play_end_applies_pending_events_and_gauge_regardless_of_time() {
    let mut session = remote_session();
    session.push_remote_opponent_events(vec![RemoteOpponentEvent {
        time_us: 50_000_000,
        lane: Lane::Key1.index() as u8,
        judge: 0,
        side: 0,
        delta_us: 0,
        advances: true,
        note_id: Some(1),
    }]);
    session.push_remote_opponent_gauges(vec![sample(50_000_000, 33.0, Some(GaugeType::Easy))]);
    at(&mut session, 500_000);
    assert_eq!(session.opponent.independent.as_ref().unwrap().score.ex_score(), 0);
    assert_eq!(shown(&session).0, GaugeType::Normal);

    // The player's single note is missed and the natural result settles.
    at(&mut session, 5_000_000);
    assert!(session.scoring_closed_at.is_some());
    assert_eq!(session.opponent.independent.as_ref().unwrap().score.ex_score(), 2);
    assert_eq!((shown(&session).0, shown(&session).1), (GaugeType::Easy, 33.0));
}

#[test]
fn manual_flush_applies_everything_and_failed_ending_flushes() {
    let mut session = remote_session();
    session.push_remote_opponent_gauges(vec![sample(60_000_000, 12.0, Some(GaugeType::Easy))]);
    session.flush_remote_opponent();
    assert_eq!(shown(&session).1, 12.0);

    let mut session = remote_session();
    session.push_remote_opponent_gauges(vec![sample(60_000_000, 21.0, Some(GaugeType::Easy))]);
    at(&mut session, 100_000);
    assert_eq!(shown(&session).0, GaugeType::Normal);
    session.state = PlayState::Failed;
    at(&mut session, 200_000);
    assert_eq!(shown(&session).1, 21.0);
}

fn wire(
    time_us: i64,
    judge: u8,
    side: u8,
    delta_us: i64,
    note_id: Option<u32>,
    advances: bool,
) -> RemoteOpponentEvent {
    RemoteOpponentEvent {
        time_us,
        lane: Lane::Key1.index() as u8,
        judge,
        side,
        delta_us,
        advances,
        note_id,
    }
}

fn stats_events() -> Vec<RemoteOpponentEvent> {
    vec![
        wire(0, 0, 1, 5_000, Some(1), true),
        wire(0, 1, 2, 15_000, Some(1), false),
        wire(0, 3, 2, 100_000, Some(1), false),
        wire(0, 4, 1, 120_000, Some(1), false),
        wire(0, 5, 1, 3_000, None, false),
    ]
}

#[test]
fn remote_opponent_statistics_match_the_hand_computed_values() {
    let mut session = remote_session();
    session.push_remote_opponent_events(stats_events());
    at(&mut session, 100_000);
    let display = session.opponent.display_state(1).unwrap();
    let judges = &display.score.judges;
    // FAST total excludes PGREAT: POOR (fast) + empty POOR (fast); SLOW: GREAT + BAD.
    assert_eq!(
        judges.fast_great
            + judges.fast_good
            + judges.fast_bad
            + judges.fast_poor
            + judges.fast_empty_poor,
        2
    );
    assert_eq!(
        judges.slow_great
            + judges.slow_good
            + judges.slow_bad
            + judges.slow_poor
            + judges.slow_empty_poor,
        2
    );
    assert_eq!(display.score.cb(), 2);
    assert_eq!(judges.fast_empty_poor + judges.slow_empty_poor, 1);
    // Points are -delta of the judged notes: -5, -15, -100, -120 ms.
    let timing = display.timing.unwrap();
    assert!((timing.average_ms - -60.0).abs() < 1e-4, "{timing:?}");
    assert!((timing.stddev_ms - 50.6211).abs() < 1e-3, "{timing:?}");
}

#[test]
fn remote_opponent_clear_lamp_is_received_or_derived() {
    let mut session = remote_session();
    // Not all notes processed: no lamp.
    assert_eq!(session.opponent.display_state(1).unwrap().clear_lamp(), 0);
    assert!(!session.opponent.display_state(1).unwrap().all_notes_processed());
    session.push_remote_opponent_events(stats_events());
    at(&mut session, 100_000);
    let display = session.opponent.display_state(1).unwrap();
    assert!(display.all_notes_processed());
    // The local NORMAL gauge (TOTAL 160 over one note) ends above its border: its lamp.
    assert_eq!(display.clear_lamp(), bmz_core::clear::ClearType::Normal as u8);
    // The gauge the opponent sent is below the border: FAILED.
    session.push_remote_opponent_gauges(vec![sample(0, 10.0, Some(GaugeType::Normal))]);
    at(&mut session, 200_000);
    assert_eq!(
        session.opponent.display_state(1).unwrap().clear_lamp(),
        bmz_core::clear::ClearType::Failed as u8
    );
    session.set_remote_opponent_clear(Some(5));
    assert_eq!(session.opponent.display_state(1).unwrap().clear_lamp(), 5);
    // A sent value above the range is clamped; forgetting returns to the derived value.
    session.set_remote_opponent_clear(Some(200));
    assert_eq!(session.opponent.display_state(1).unwrap().clear_lamp(), 10);
    session.set_remote_opponent_clear(None);
    assert_eq!(
        session.opponent.display_state(1).unwrap().clear_lamp(),
        bmz_core::clear::ClearType::Failed as u8
    );

    // A clean full combo derives the combo lamp from the counts.
    let mut session = remote_session();
    session.push_remote_opponent_events(vec![wire(0, 0, 1, 1_000, Some(1), true)]);
    session.push_remote_opponent_gauges(vec![sample(0, 90.0, Some(GaugeType::Normal))]);
    at(&mut session, 100_000);
    assert_eq!(
        session.opponent.display_state(1).unwrap().clear_lamp(),
        bmz_core::clear::ClearType::Max as u8
    );
}

#[test]
fn judgements_arriving_after_the_play_ended_are_applied_at_once() {
    let mut session = remote_session();
    at(&mut session, 5_000_000);
    assert!(session.scoring_closed_at.is_some());
    assert_eq!(session.opponent.independent.as_ref().unwrap().score.ex_score(), 0);
    // After the player's own play ended, before the Result: applied regardless of time.
    session.push_remote_opponent_events(vec![wire(900_000_000, 0, 1, 1_000, Some(1), true)]);
    session.push_remote_opponent_gauges(vec![sample(900_000_000, 44.0, Some(GaugeType::Easy))]);
    at(&mut session, 5_100_000);
    assert_eq!(session.opponent.independent.as_ref().unwrap().score.ex_score(), 2);
    assert_eq!(shown(&session).1, 44.0);
}

#[test]
fn remote_opponent_timing_follows_the_player_definition() {
    // Whole milliseconds truncated toward zero, +-150 ms only, point = -delta.
    let mut session = remote_session();
    session.push_remote_opponent_events(vec![
        wire(0, 0, 2, 1_999, Some(1), true),
        wire(0, 1, 1, -2_600, Some(1), false),
        wire(0, 3, 2, 151_000, Some(1), false),
        wire(0, 3, 1, -151_000, Some(1), false),
        wire(0, 2, 2, 150_999, Some(1), false),
    ]);
    at(&mut session, 100_000);
    // Points: -1, +2, (-151 out), (+151 out), -150 -> -1, 2, -150.
    let timing = session.opponent.display_state(1).unwrap().timing.unwrap();
    let expected_avg = (-1.0 + 2.0 - 150.0) / 3.0_f32;
    assert!((timing.average_ms - expected_avg).abs() < 1e-4, "{timing:?}");
    let var = ((-1.0 - expected_avg).powi(2)
        + (2.0 - expected_avg).powi(2)
        + (-150.0 - expected_avg).powi(2))
        / 3.0;
    assert!((timing.stddev_ms - var.sqrt()).abs() < 1e-3, "{timing:?}");

    // Everything out of range: no statistics.
    let mut session = remote_session();
    session.push_remote_opponent_events(vec![wire(0, 4, 2, 400_000, Some(1), true)]);
    at(&mut session, 100_000);
    assert!(session.opponent.display_state(1).unwrap().timing.is_none());
}
