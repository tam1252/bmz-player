//! docs/battle.md 13.4 D3 / D4 / D5 / D6 (bmz-gameplay 側の `Remote` の相手のゲージ)。
//! 期待値は仕様と定義（ゲージの最大値・ボーダー・GASの下位移動）から手で求めています。
//! 判定の符号: PGREAT=0 GREAT=1 GOOD=2 BAD=3 POOR=4 空POOR=5。side: 1 FAST / 2 SLOW（delta != 0）。

use super::*;
use bmz_core::clear::GaugeType;

use crate::gauge::{GaugeAutoShiftMode, GaugeRuntimeDefinition};

/// 7K。Key1 に id 1..=count のノーツを 1 秒ずつ、`offset_us` から置く。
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

/// 自分の譜面を遠い時刻に置く（入力がないため、ここでは自分のプレイは終わらない）。
const FAR_PRIMARY_US: i64 = 100_000_000;

/// Remote の相手。ゲージは `gauge` を使う（手元の計算）。自分の譜面は `primary_offset_us` から置く。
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

fn remote_session_with_gauge(count: u32, gauge: GaugeState) -> GameSession {
    remote_session_with(count, gauge, FAR_PRIMARY_US)
}

fn remote_session(count: u32) -> GameSession {
    remote_session_with_gauge(count, GaugeState::new(GaugeType::Normal, 160.0, count))
}

/// 自分の譜面が 1 秒ごとに続き、譜面の終わりで自分のプレイが終わる。
fn remote_session_ending(count: u32) -> GameSession {
    remote_session_with(count, GaugeState::new(GaugeType::Normal, 160.0, count), 0)
}

fn at(session: &mut GameSession, time_us: i64) {
    session.audio_clock =
        AudioClock::with_position(48_000, 0, time_us, Arc::new(AtomicU64::new(0)), true);
    advance_session_frame(session, &mut TestAudio::default());
}

fn sample(time_us: i64, gauge: f32, gauge_type: Option<GaugeType>) -> RemoteGaugeSample {
    RemoteGaugeSample { time_us, gauge, gauge_type }
}

/// 相手の判定 1 件（`note_id` のノーツを `judge` で判定する）。
fn judged(time_us: i64, lane: Lane, judge: u8, note_id: Option<u32>) -> RemoteOpponentEvent {
    RemoteOpponentEvent {
        time_us,
        lane: lane.index() as u8,
        judge,
        // 空POOR は SLOW（2, delta 1000us）。それ以外は FAST（1, delta -500us）。
        side: if judge == 5 { 2 } else { 1 },
        delta_us: if judge == 5 { 1_000 } else { -500 },
        advances: judge != 5 && note_id.is_some(),
        note_id: if judge == 5 { None } else { note_id },
    }
}

/// 表示用の相手のゲージ（種類・値・最大値・ボーダー）。
fn shown(session: &GameSession) -> (GaugeType, f32, f32, f32) {
    let display = session.opponent.display_state(1).expect("opponent display");
    let current = display.gauge.current();
    (
        current.definition.gauge_type,
        current.value,
        current.definition.max,
        current.definition.border,
    )
}

/// `gauge_type` の定義（最大値・ボーダー）。
fn definition(gauge_type: GaugeType) -> GaugeRuntimeDefinition {
    GaugeState::new(gauge_type, 160.0, 1).current().definition.clone()
}

// D3: 届いたゲージは譜面時刻が来るまで採用されず、来ると値・種類・最大値・ボーダーが表示に反映される。
#[test]
fn d3_adopted_sample_shows_value_type_max_and_border_of_that_type() {
    let mut session = remote_session(1);
    session.push_remote_opponent_gauges(vec![sample(2_000_000, 70.0, Some(GaugeType::Easy))]);
    at(&mut session, 1_999_999);
    assert!(session.opponent.remote.as_ref().unwrap().display_gauge().is_none());
    assert_eq!(shown(&session).0, GaugeType::Normal);

    at(&mut session, 2_000_000);
    let (gauge_type, value, max, border) = shown(&session);
    let easy = definition(GaugeType::Easy);
    assert_eq!((gauge_type, value), (GaugeType::Easy, 70.0));
    assert_eq!((max, border), (easy.max, easy.border), "max/border follow the Easy definition");
}

// D3: 別々のバッチが時刻順と逆に届いても、時刻が来た順に採用され、後の値が前の値を置き換える。
#[test]
fn d3_samples_from_out_of_order_batches_are_adopted_in_time_order() {
    let mut session = remote_session(1);
    session.push_remote_opponent_gauges(vec![sample(3_000_000, 30.0, Some(GaugeType::Easy))]);
    session.push_remote_opponent_gauges(vec![
        sample(2_000_000, 20.0, Some(GaugeType::Easy)),
        sample(1_000_000, 10.0, Some(GaugeType::Easy)),
    ]);

    at(&mut session, 1_500_000);
    assert_eq!(shown(&session).1, 10.0);
    at(&mut session, 2_500_000);
    assert_eq!(shown(&session).1, 20.0);
    at(&mut session, 3_000_000);
    assert_eq!(shown(&session).1, 30.0);
}

// D3: 種類が途中で変わる（GASで Hard から Normal へ）場合も、時刻どおりに種類と値が切り替わる。
#[test]
fn d3_type_changes_are_shown_at_their_sample_time() {
    let mut session = remote_session(1);
    session.push_remote_opponent_gauges(vec![
        sample(1_000_000, 60.0, Some(GaugeType::Hard)),
        sample(2_000_000, 45.0, Some(GaugeType::Normal)),
    ]);
    at(&mut session, 1_000_000);
    assert_eq!(shown(&session).0, GaugeType::Hard);
    at(&mut session, 2_000_000);
    let (gauge_type, value, max, _) = shown(&session);
    assert_eq!((gauge_type, value), (GaugeType::Normal, 45.0));
    assert_eq!(max, definition(GaugeType::Normal).max);
}

// D4: 相手からゲージが届かない場合、自分と同じGAS設定で作った手元のゲージが上位から0になると下位へ移る。
// Hard（HardToGroove）は0になるとNormalへ移る（docs/battle.md 13.1）。
#[test]
fn d4_without_samples_the_local_gauge_shifts_down_when_the_upper_gauge_is_empty() {
    let gauge = GaugeState::new_with_auto_shift(
        GaugeType::Hard,
        GaugeAutoShiftMode::HardToGroove,
        160.0,
        60,
    );
    let mut session = remote_session_with_gauge(60, gauge);
    session.push_remote_opponent_events(
        (1..=60).map(|id| judged(0, Lane::Key1, 4, Some(id))).collect(),
    );
    session.flush_remote_opponent();

    assert!(session.opponent.remote.as_ref().unwrap().display_gauge().is_none());
    let (gauge_type, value, _, _) = shown(&session);
    assert_ne!(gauge_type, GaugeType::Hard, "the empty upper gauge must shift down");
    assert_eq!(gauge_type, GaugeType::Normal);
    assert!(value > 0.0, "the lower gauge starts from its own value, got {value}");
}

// D4: GAS がオフの相手のゲージは、0になっても種類が固定のまま（従来どおり）。
#[test]
fn d4_with_gas_off_the_local_gauge_stays_on_its_fixed_type_at_zero() {
    let gauge = GaugeState::new(GaugeType::Hard, 160.0, 60);
    let mut session = remote_session_with_gauge(60, gauge);
    session.push_remote_opponent_events(
        (1..=60).map(|id| judged(0, Lane::Key1, 4, Some(id))).collect(),
    );
    session.flush_remote_opponent();

    let (gauge_type, value, _, _) = shown(&session);
    assert_eq!(gauge_type, GaugeType::Hard);
    assert_eq!(value, 0.0);
}

// D5: NaN・負・最大値超え・知らない種類は読み捨てられ、1件も採用していなければ手元の計算を表示する。
#[test]
fn d5_invalid_samples_keep_showing_the_local_gauge_value() {
    let mut session = remote_session(1);
    session.push_remote_opponent_events(vec![judged(0, Lane::Key1, 1, Some(1))]);
    session.push_remote_opponent_gauges(vec![
        sample(0, f32::NAN, Some(GaugeType::Normal)),
        sample(0, -0.5, Some(GaugeType::Normal)),
        sample(0, 1_000.0, Some(GaugeType::Normal)),
        sample(0, 10.0, None),
    ]);
    at(&mut session, 100_000);
    assert!(session.opponent.remote.as_ref().unwrap().display_gauge().is_none());
    let local = session.opponent.independent.as_ref().unwrap().gauge.current().value;
    assert_eq!(shown(&session).1, local, "display equals the locally computed value");
}

// D5: 有効な値を採用したあとに届く不正な値は読み捨て、採用済みの値を保つ。
#[test]
fn d5_a_previously_adopted_value_is_kept_after_invalid_samples() {
    let mut session = remote_session(1);
    session.push_remote_opponent_gauges(vec![sample(1_000_000, 64.0, Some(GaugeType::Hard))]);
    session.push_remote_opponent_gauges(vec![
        sample(2_000_000, f32::NAN, Some(GaugeType::Hard)),
        sample(2_000_000, 500.0, Some(GaugeType::Hard)),
        sample(2_000_000, -3.0, Some(GaugeType::Hard)),
        sample(2_000_000, 10.0, None),
    ]);
    at(&mut session, 1_000_000);
    assert_eq!(
        shown(&session),
        (
            GaugeType::Hard,
            64.0,
            definition(GaugeType::Hard).max,
            definition(GaugeType::Hard).border
        )
    );
    at(&mut session, 3_000_000);
    assert_eq!(shown(&session).0, GaugeType::Hard);
    assert_eq!(shown(&session).1, 64.0);
}

// D5: 20,000 件を超えるゲージを1回で渡しても壊れず、時刻が来た最新の有効な値が表示される。
#[test]
fn d5_more_than_twenty_thousand_samples_in_one_push_are_applied() {
    let mut session = remote_session(1);
    let mut batch: Vec<RemoteGaugeSample> = (0..20_000_i64)
        .map(|t| sample(t, (t % 100) as f32 + 0.5, Some(GaugeType::Normal)))
        .collect();
    batch.push(sample(20_000, f32::NAN, Some(GaugeType::Normal)));
    batch.push(sample(20_001, 50.0, None));
    assert_eq!(batch.len(), 20_002);
    session.push_remote_opponent_gauges(batch);

    at(&mut session, 1_000_000);
    // 時刻 19_999 の値（19_999 % 100 + 0.5）。後ろの NaN と知らない種類は読み捨て。
    assert_eq!(shown(&session).1, 99.5);
    assert_eq!(
        session.opponent.remote.as_ref().unwrap().pending_gauge_len(),
        0,
        "all samples were due"
    );

    // The batch is also kept until its time comes: a later push at a future time stays pending.
    session.push_remote_opponent_gauges(vec![sample(9_000_000, 1.0, Some(GaugeType::Normal))]);
    at(&mut session, 2_000_000);
    assert_eq!(session.opponent.remote.as_ref().unwrap().pending_gauge_len(), 1);
    assert_eq!(shown(&session).1, 99.5);
}

// D6: プレイ終了時に、時刻の来ていない判定とゲージがすべて適用され、EX と判定数は送られた列の全体と一致する。
#[test]
fn d6_play_end_applies_all_pending_judgements_and_gauges_regardless_of_time() {
    let mut session = remote_session_ending(4);
    // 送信順は時刻順ではなく、すべて遠い未来（100 秒以降）。ノーツはすべて Key1（4 鍵の譜面）。
    // judged() の side は 1（FAST）で、delta は -500us。
    session.push_remote_opponent_events(vec![
        judged(104_000_000, Lane::Key1, 4, Some(4)), // POOR, FAST（この順で適用されると最後）
        judged(102_000_000, Lane::Key1, 1, Some(2)), // GREAT, FAST
        judged(500_000_000, Lane::Key1, 5, None),    // 空POOR（advances なし）
        judged(101_000_000, Lane::Key1, 0, Some(1)), // PGREAT, FAST
        judged(103_000_000, Lane::Key1, 3, Some(3)), // BAD, FAST
    ]);
    session.push_remote_opponent_gauges(vec![
        sample(900_000_000, 12.0, Some(GaugeType::Easy)),
        sample(300_000_000, 9.0, Some(GaugeType::Easy)),
    ]);

    at(&mut session, 500_000);
    assert_eq!(opponent_score(&session).past_notes, 0, "nothing is due before the play ends");
    assert!(session.opponent.remote.as_ref().unwrap().display_gauge().is_none());

    at(&mut session, 10_000_000);
    assert!(session.scoring_closed_at.is_some(), "the player's own play has ended");
    let remote = session.opponent.remote.as_ref().unwrap();
    assert_eq!(remote.pending_len(), 0, "every judgement is applied at play end");
    assert_eq!(remote.pending_gauge_len(), 0, "every gauge sample is applied at play end");

    let score = opponent_score(&session);
    let j = &score.judges;
    assert_eq!(score.past_notes, 4);
    // EX = PGREAT FAST 2 + GREAT FAST 1 + BAD 0 + POOR 0。
    assert_eq!(score.ex_score(), 3);
    assert_eq!(j.fast_pgreat, 1);
    assert_eq!(j.fast_great, 1);
    assert_eq!(j.fast_bad, 1);
    assert_eq!(j.fast_poor, 1, "the POOR at 104 s is FAST");
    assert_eq!(j.slow_empty_poor, 1, "the empty POOR is SLOW");
    assert_eq!(j.fast_empty_poor, 0);
    assert_eq!(score.ghost, vec![0, 1, 3, 4], "advancing judgements in note order of arrival time");
    // 最後の時刻のゲージ（900 秒）が表示される。
    assert_eq!(shown(&session).1, 12.0);
    assert_eq!(shown(&session).0, GaugeType::Easy);
}

fn opponent_score(session: &GameSession) -> &ScoreState {
    &session.opponent.independent.as_ref().expect("opponent").score
}
