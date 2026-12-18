//! docs/battle.md 11.6 B3-B6 の受け入れ確認（bmz-gameplay 側の `Remote` の相手）。
//! 期待値は判定の定義から手で求めて書いてあり、実装の戻り値から逆算していません。
//! 判定の符号: PGREAT=0 GREAT=1 GOOD=2 BAD=3 POOR=4 空POOR=5。side: 1 FAST / 2 SLOW（delta != 0）。

use super::*;

/// 7K。Key1〜Key4 に id 1〜4 のノーツが 1 / 2 / 3 / 4 秒にある。
fn four_note_chart() -> PlayableChart {
    let mut chart = chart_with_keysound();
    chart.lane_notes = std::array::from_fn(|_| Vec::new());
    for (id, lane) in [(1, Lane::Key1), (2, Lane::Key2), (3, Lane::Key3), (4, Lane::Key4)] {
        chart.lane_notes[lane.index()].push(NoteEvent {
            id: NoteId(id),
            lane,
            kind: NoteKind::Tap,
            tick: ChartTick(0),
            time: TimeUs(i64::from(id) * 1_000_000),
            sound: None,
            layered_sounds: Vec::new(),
            damage: None,
        });
    }
    chart.total_notes = 4;
    chart.end_time = TimeUs(4_000_000);
    chart
}

fn remote_session() -> GameSession {
    let primary = four_note_chart();
    let opponent_chart = Arc::new(four_note_chart());
    let window = JudgeWindow::symmetric(16_000, 40_000, 80_000, 120_000, 500_000, 200_000);
    let mut session = session_with_autoplay(primary);
    session.autoplay = None;
    session.opponent.independent = Some(BattleOpponentSession {
        conditional: Default::default(),
        chart: Arc::clone(&opponent_chart),
        key_mode: opponent_chart.metadata.key_mode,
        scored_total_notes: 4,
        judge: JudgeEngine::new(window).with_chart_index(Arc::clone(&opponent_chart)),
        base_judge_windows: JudgeWindows::uniform(window),
        rule_mode: RuleMode::Beatoraja,
        score: ScoreState::default(),
        gauge: GaugeState::new(bmz_core::clear::GaugeType::Normal, 160.0, 4),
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

/// 相手の判定 1 件。side 1 は FAST、side 2 は SLOW（delta 1000us）。空POORは note_id なし・advances なし。
fn ev(time_us: i64, lane: Lane, judge: u8, side: u8, note_id: Option<u32>) -> RemoteOpponentEvent {
    let empty = judge == 5;
    RemoteOpponentEvent {
        time_us,
        lane: lane.index() as u8,
        judge,
        side,
        delta_us: if side == 0 { 0 } else { 1_000 },
        advances: !empty && note_id.is_some(),
        note_id,
    }
}

/// 自分の音声時刻を `time_us` に進めてフレームを1回進める。
fn at(session: &mut GameSession, time_us: i64) {
    session.audio_clock =
        AudioClock::with_position(48_000, 0, time_us, Arc::new(AtomicU64::new(0)), true);
    advance_session_frame(session, &mut TestAudio::default());
}

fn opponent(session: &GameSession) -> &BattleOpponentSession {
    session.opponent.independent.as_ref().expect("opponent")
}

fn pending(session: &GameSession) -> usize {
    session.opponent.remote.as_ref().expect("remote").pending_len()
}

/// BP = BAD + POOR + 空POOR（FAST / SLOW の合計）。
fn bp_count(session: &GameSession) -> u32 {
    let j = &opponent(session).score.judges;
    j.fast_bad + j.slow_bad + j.fast_poor + j.slow_poor + j.fast_empty_poor + j.slow_empty_poor
}

// B3: 譜面時刻より先の判定は適用されず、時刻が来ると適用される。適用後の値は手計算と一致する。
#[test]
fn b3_events_apply_when_their_time_arrives_and_totals_match_hand_computed_values() {
    let mut session = remote_session();
    // 送信順は時刻順ではない。
    session.push_remote_opponent_events(vec![
        ev(4_000_000, Lane::Key4, 4, 2, Some(4)), // POOR, SLOW
        ev(2_000_000, Lane::Key2, 1, 2, Some(2)), // GREAT, SLOW
        ev(4_500_000, Lane::Key1, 5, 2, None),    // 空POOR, SLOW（advances なし）
        ev(1_000_000, Lane::Key1, 0, 1, Some(1)), // PGREAT, FAST
        ev(3_000_000, Lane::Key3, 3, 1, Some(3)), // BAD, FAST
    ]);

    // (時刻, past_notes, EX, combo, max_combo)。EX = PGREAT*2 + GREAT。
    let steps = [
        (999_999, 0, 0, 0, 0),
        (1_000_000, 1, 2, 1, 1),
        (1_999_999, 1, 2, 1, 1),
        (2_000_000, 2, 3, 2, 2),
        (3_000_000, 3, 3, 0, 2),
        (4_000_000, 4, 3, 0, 2),
        (4_500_000, 4, 3, 0, 2),
    ];
    for (time, past, ex, combo, max_combo) in steps {
        at(&mut session, time);
        let score = &opponent(&session).score;
        assert_eq!(
            (score.past_notes, score.ex_score(), score.combo, score.max_combo),
            (past, ex, combo, max_combo),
            "state at {time} us"
        );
    }

    let score = &opponent(&session).score;
    let j = &score.judges;
    assert_eq!(j.fast_pgreat, 1);
    assert_eq!(j.slow_pgreat, 0);
    assert_eq!(j.slow_great, 1);
    assert_eq!(j.fast_great, 0);
    assert_eq!(j.fast_bad, 1);
    assert_eq!(j.slow_poor, 1);
    assert_eq!(j.fast_empty_poor + j.slow_empty_poor, 1);
    assert_eq!(bp_count(&session), 3, "BAD + POOR + empty POOR");
    // 判定列（advances のみ）は PGREAT, GREAT, BAD, POOR の順。空POORは含まない。
    assert_eq!(score.ghost, vec![0, 1, 3, 4]);
    assert_eq!(pending(&session), 0);
}

// B3: 別々のバッチで時刻順が逆に届いても、時刻の早いものから適用される。
#[test]
fn b3_batches_pushed_out_of_order_are_applied_in_time_order() {
    let mut session = remote_session();
    session.push_remote_opponent_events(vec![ev(3_000_000, Lane::Key3, 1, 2, Some(3))]);
    session.push_remote_opponent_events(vec![
        ev(2_000_000, Lane::Key2, 3, 1, Some(2)),
        ev(1_000_000, Lane::Key1, 0, 1, Some(1)),
    ]);
    at(&mut session, 3_000_000);
    let score = &opponent(&session).score;
    // 時刻順に適用すると PGREAT(c1) BAD(c0) GREAT(c1) で max_combo は 1。
    // 届いた順なら GREAT(c1) BAD(c0) PGREAT(c1) で、どちらも max_combo は 1 になるため、
    // 判定列（ghost）の並びで順序を確かめる。
    assert_eq!(score.ghost, vec![0, 3, 1]);
    assert_eq!(score.max_combo, 1);
    assert_eq!(score.combo, 1);
    assert_eq!(score.ex_score(), 3);
    assert_eq!(score.past_notes, 3);
}

// B4: 判定が届かないノーツが判定線を過ぎても、見逃しPOORにならない（届いたぶんだけ進む）。
#[test]
fn b4_notes_without_a_received_event_are_not_missed_after_the_judge_line() {
    let mut session = remote_session();
    session.push_remote_opponent_events(vec![ev(1_000_000, Lane::Key1, 0, 1, Some(1))]);
    at(&mut session, 10_000_000);
    let opponent = opponent(&session);
    assert_eq!(opponent.score.past_notes, 1, "only the received note advances");
    assert_eq!(opponent.score.ghost, vec![0]);
    assert_eq!(bp_count(&session), 0);
    assert_eq!(opponent.score.judges.fast_poor + opponent.score.judges.slow_poor, 0);
    assert_eq!(opponent.judge.judged_notes.len(), 1, "notes 2..4 stay unjudged");
    assert!(!opponent.judge.judged_notes.contains_key(&NoteId(2)));
}

// B4: 1件も届かない場合も、判定線を過ぎた4ノーツはすべて未判定のまま。
#[test]
fn b4_without_any_event_no_note_is_judged_or_missed() {
    let mut session = remote_session();
    at(&mut session, 10_000_000);
    let opponent = opponent(&session);
    assert_eq!(opponent.score.past_notes, 0);
    assert_eq!(opponent.score.judges.fast_poor + opponent.score.judges.slow_poor, 0);
    assert!(opponent.judge.judged_notes.is_empty());
    assert_eq!(bp_count(&session), 0);
}

// B5: 相手の判定が届いていなくても（未到達の判定が残っていても）、自分の全ノーツ処理で結果が確定する。
// docs/battle.md 13.2 により、自分のプレイ終了時には届いている判定を譜面時刻に関係なくすべて適用してから
// 相手の値を確定する。そのため、譜面時刻の遠い未来の判定も、自分の終了時点で適用される。
#[test]
fn b5_primary_result_settles_and_pending_remote_events_are_applied_at_play_end() {
    let mut session = remote_session();
    // 譜面時刻に届かない判定（1000秒後）を1件残す。
    session.push_remote_opponent_events(vec![ev(1_000_000_000, Lane::Key1, 0, 1, Some(1))]);

    at(&mut session, 0);
    assert!(!natural_result_settled(&session, TimeUs(0)), "primary notes are not done yet");
    assert_eq!(pending(&session), 1, "not applied before the player's play ends");

    at(&mut session, 10_000_000);
    assert!(session.judge.is_exhausted(&session.chart), "primary notes all judged");
    assert!(natural_result_settled(&session, TimeUs(10_000_000)));
    // 13.2: at play end the far-future event is applied, so the opponent's values are final.
    assert_eq!(pending(&session), 0, "pending events are applied at play end");
    assert_eq!(opponent(&session).score.past_notes, 1);
    assert_eq!(opponent(&session).score.ex_score(), 2, "PGREAT (FAST) = 2 EX");
}

// B6: 存在しない note_id・範囲外レーン・不正な判定/side・負の時刻・u32::MAX の id が混ざっても壊れず、
// 正しい判定だけが適用される。
#[test]
fn b6_malformed_events_are_skipped_and_valid_events_still_apply() {
    let mut session = remote_session();
    let mut batch = vec![
        ev(0, Lane::Key3, 0, 1, Some(99)),       // 存在しない id
        ev(0, Lane::Key3, 0, 1, Some(u32::MAX)), // u32::MAX の id
        RemoteOpponentEvent { lane: u8::MAX, ..ev(0, Lane::Key1, 0, 1, Some(1)) }, // レーン範囲外
        RemoteOpponentEvent { lane: 8, ..ev(0, Lane::Key1, 0, 1, Some(1)) }, // Key8 は7Kで無効
        ev(0, Lane::Key3, 6, 1, Some(3)),        // 判定符号 6
        ev(0, Lane::Key3, 255, 1, Some(3)),      // 判定符号 255
        ev(0, Lane::Key3, 0, 3, Some(3)),        // side 3
        ev(0, Lane::Key3, 0, 255, Some(3)),      // side 255
    ];
    // 負の時刻の有効な判定は、すぐ（時刻 0 の処理で）適用される。
    batch.push(ev(-5_000_000, Lane::Key1, 0, 1, Some(1)));
    batch.push(ev(2_000_000, Lane::Key2, 1, 2, Some(2)));
    session.push_remote_opponent_events(batch);

    at(&mut session, 0);
    {
        let opponent = opponent(&session);
        assert_eq!(opponent.score.past_notes, 1);
        assert_eq!(opponent.score.ex_score(), 2);
        assert_eq!(opponent.score.ghost, vec![0]);
        assert_eq!(opponent.judge.judged_notes.len(), 1, "only note 1 is judged");
        assert!(opponent.judge.judged_notes.contains_key(&NoteId(1)));
    }

    at(&mut session, 2_000_000);
    let opponent = opponent(&session);
    assert_eq!(opponent.score.past_notes, 2);
    assert_eq!(opponent.score.ex_score(), 3);
    assert_eq!(opponent.score.combo, 2);
    assert_eq!(opponent.judge.judged_notes.len(), 2);
    assert_eq!(pending(&session), 0);
}

// B6: 100,000 件を1回で渡しても壊れない。無効な判定が大量にあっても、有効な判定は適用される。
#[test]
fn b6_one_hundred_thousand_events_in_one_push_do_not_break_the_session() {
    let mut session = remote_session();
    // 時刻を降順にして、待ち行列への挿入が最も不利な入力にする。
    let mut batch: Vec<RemoteOpponentEvent> = (0..100_000_i64)
        .rev()
        .map(|t| ev(t, Lane::Key1, 9, 1, Some(1))) // 判定符号 9 はすべて無効
        .collect();
    batch.push(ev(0, Lane::Key1, 0, 1, Some(1))); // 有効: 時刻 0 のPGREAT
    session.push_remote_opponent_events(batch);

    at(&mut session, 100_000);
    assert_eq!(pending(&session), 0);
    let opponent = opponent(&session);
    assert_eq!(opponent.score.past_notes, 1);
    assert_eq!(opponent.score.ex_score(), 2);
    assert_eq!(opponent.judge.judged_notes.len(), 1);
}
