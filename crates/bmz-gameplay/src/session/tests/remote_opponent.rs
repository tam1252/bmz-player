use super::*;

fn remote_chart() -> PlayableChart {
    let mut chart = chart_with_keysound();
    chart.lane_notes[Lane::Key1.index()][0].time = TimeUs(1_000_000);
    chart.lane_notes[Lane::Key2.index()].push(NoteEvent {
        id: NoteId(2),
        lane: Lane::Key2,
        kind: NoteKind::Tap,
        tick: ChartTick(0),
        time: TimeUs(2_000_000),
        sound: None,
        layered_sounds: Vec::new(),
        damage: None,
    });
    chart.total_notes = 2;
    chart.end_time = TimeUs(2_000_000);
    chart
}

fn remote_session() -> GameSession {
    let primary = remote_chart();
    let opponent_chart = Arc::new(remote_chart());
    let window = JudgeWindow::symmetric(16_000, 40_000, 80_000, 120_000, 500_000, 200_000);
    let mut session = session_with_autoplay(primary);
    session.autoplay = None;
    session.opponent.independent = Some(BattleOpponentSession {
        conditional: Default::default(),
        chart: Arc::clone(&opponent_chart),
        key_mode: opponent_chart.metadata.key_mode,
        scored_total_notes: 2,
        judge: JudgeEngine::new(window).with_chart_index(Arc::clone(&opponent_chart)),
        base_judge_windows: JudgeWindows::uniform(window),
        rule_mode: RuleMode::Beatoraja,
        score: ScoreState::default(),
        gauge: GaugeState::new(bmz_core::clear::GaugeType::Normal, 160.0, 2),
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

fn event(time_us: i64, lane: Lane, judge: u8, note_id: Option<u32>) -> RemoteOpponentEvent {
    RemoteOpponentEvent {
        time_us,
        lane: lane.index() as u8,
        judge,
        side: 2,
        delta_us: 1_000,
        advances: note_id.is_some(),
        note_id,
    }
}

fn at(session: &mut GameSession, time_us: i64) {
    session.audio_clock =
        AudioClock::with_position(48_000, 0, time_us, Arc::new(AtomicU64::new(0)), true);
    advance_session_frame(session, &mut TestAudio::default());
}

#[test]
fn remote_opponent_applies_events_only_when_chart_time_arrives() {
    let mut session = remote_session();
    session.push_remote_opponent_events(vec![
        event(2_000_000, Lane::Key2, 1, Some(2)),
        event(1_000_000, Lane::Key1, 0, Some(1)),
    ]);

    at(&mut session, 500_000);
    assert_eq!(session.opponent.independent.as_ref().unwrap().score.past_notes, 0);

    at(&mut session, 1_000_000);
    let opponent = session.opponent.independent.as_ref().unwrap();
    assert_eq!(opponent.score.ex_score(), 2);
    assert_eq!(opponent.score.combo, 1);
    assert!(opponent.judge.judged_notes.contains_key(&NoteId(1)));
    assert!(session.recent_display_judgements.iter().any(|e| e.judgement.lane == Lane::Key8));
    assert_eq!(session.score.past_notes, 0);

    at(&mut session, 2_000_000);
    let opponent = session.opponent.independent.as_ref().unwrap();
    assert_eq!(opponent.score.ex_score(), 3);
    assert_eq!(opponent.score.combo, 2);
    assert_eq!(opponent.score.past_notes, 2);
}

#[test]
fn remote_opponent_never_misses_locally_and_does_not_gate_the_result() {
    let mut session = remote_session();
    at(&mut session, 5_000_000);
    let opponent = session.opponent.independent.as_ref().unwrap();
    assert_eq!(opponent.score.past_notes, 0);
    assert!(opponent.judge.judged_notes.is_empty());
    // The player's own notes were all judged as misses by the primary engine.
    assert!(session.judge.is_exhausted(&session.chart));
    assert!(natural_result_settled(&session, TimeUs(5_000_000)));
}

#[test]
fn remote_opponent_ignores_malformed_events() {
    let mut session = remote_session();
    let mut bad_side = event(0, Lane::Key1, 0, Some(1));
    bad_side.side = 9;
    session.push_remote_opponent_events(vec![
        event(0, Lane::Key1, 0, Some(99)),
        event(0, Lane::Key8, 0, Some(1)),
        RemoteOpponentEvent { lane: 200, ..event(0, Lane::Key1, 0, Some(1)) },
        event(0, Lane::Key1, 7, Some(1)),
        event(0, Lane::Key1, 0, None),
        bad_side,
    ]);
    at(&mut session, 100_000);
    let opponent = session.opponent.independent.as_ref().unwrap();
    assert_eq!(opponent.score.past_notes, 0);
    assert_eq!(opponent.score.ex_score(), 0);
    assert_eq!(session.opponent.remote.as_ref().unwrap().pending_len(), 0);
}

#[test]
fn remote_opponent_empty_poor_and_clear() {
    let mut session = remote_session();
    session.push_remote_opponent_events(vec![event(0, Lane::Key3, 5, None)]);
    at(&mut session, 100_000);
    let opponent = session.opponent.independent.as_ref().unwrap();
    assert_eq!(opponent.score.past_notes, 0);
    assert_eq!(opponent.score.judges.fast_empty_poor + opponent.score.judges.slow_empty_poor, 1);

    session.push_remote_opponent_events(vec![event(3_000_000, Lane::Key1, 0, Some(1))]);
    assert_eq!(session.opponent.remote.as_ref().unwrap().pending_len(), 1);
    session.clear_remote_opponent_events();
    assert_eq!(session.opponent.remote.as_ref().unwrap().pending_len(), 0);
}
