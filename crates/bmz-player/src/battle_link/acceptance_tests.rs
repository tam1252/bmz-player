//! docs/battle.md 4.7 のうち、既存の `tests` モジュールに無かった確認。
//! 名前はすべて `battle_link_` で始め、`cargo test -p bmz-player --locked battle_link` で実行する。

use super::*;
use bms_battle_proto::LinkCommand;
use bmz_chart::model::{
    ChartMetadata, LongNotePair, LongNoteStyle, NoteEvent, NoteKind, PlayableChart,
};
use bmz_core::chart::ChartIdentity;
use bmz_core::ids::NoteId;
use bmz_core::input::{InputDeviceKind, InputEvent, InputKind, InputSource};
use bmz_core::judge::{Judge, TimingSide};
use bmz_core::lane::{LANE_COUNT, Lane};
use bmz_core::time::{ChartTick, TimeUs};
use bmz_gameplay::judge::model::JudgementEvent;
use bmz_gameplay::session::{SkinRuntimeEvent, SkinRuntimeEventKind};

use crate::config::profile_config::SRandomCorrectionConfig;
use crate::screens::play_session::{DEFAULT_H_RANDOM_THRESHOLD_MS, SRandomScheme};
use crate::screens::play_start::PlayStartOptions;
use crate::select_options::ArrangeOption;

// ---------------------------------------------------------------------------
// arm（seed固定）
// ---------------------------------------------------------------------------

fn armed(seed: u64, arrange: Option<ArrangeOption>) -> ArmedBattleSeed {
    ArmedBattleSeed {
        seed,
        bms_random_seed: 0x0123_4567_89ab_cdef,
        arrange,
        mirror: false,
        opponent: None,
        lr2_seed: None,
    }
}

#[test]
fn battle_link_arm_splits_seed_into_two_24_bit_arrangement_seeds() {
    let cases: [(u64, i64, i64); 6] = [
        (0, 0, 0),
        (0xab_cdef, 0xab_cdef, 0),
        (1 << 24, 0, 1),
        (0xff_ffff_ffff, 0xff_ffff, 0xffff),
        (0xffff_ffff_ffff, 0xff_ffff, 0xff_ffff),
        (0x12_3456_789a, 0x56_789a, 0x1234),
    ];
    for (seed, p1, p2) in cases {
        let mut options = PlayStartOptions::default();
        apply_armed_seed(&mut options, &armed(seed, None));
        assert_eq!(options.arrange_seed, Some(p1), "P1 of seed {seed:#x}");
        assert_eq!(options.arrange_seed_2p, Some(p2), "P2 of seed {seed:#x}");
    }
    // 2つの24ビット値から PlayStart.seed (P1 + P2 * 2^24) へ戻る。
    let seed = 0xff_ffff_ffff;
    let mut options = PlayStartOptions::default();
    apply_armed_seed(&mut options, &armed(seed, None));
    assert_eq!(combined_seed(options.arrange_seed, options.arrange_seed_2p), seed);
}

#[test]
fn battle_link_arm_sets_bms_random_seed_and_clears_trainer_and_legacy_flags() {
    let mut options = PlayStartOptions {
        random_trainer_seed: Some(5),
        legacy_arrange_seed: true,
        ..Default::default()
    };
    apply_armed_seed(&mut options, &armed(42, None));
    assert_eq!(options.bms_random_seed, Some(0x0123_4567_89ab_cdef));
    assert_eq!(options.random_trainer_seed, None);
    assert!(!options.legacy_arrange_seed);
}

#[test]
fn battle_link_arm_pins_s_random_scheme_and_h_random_threshold() {
    let mut options = PlayStartOptions {
        s_random_scheme_2p: Some(SRandomScheme::Legacy40MsV1),
        h_random_threshold_ms: Some(7),
        ..Default::default()
    };
    apply_armed_seed(&mut options, &armed(1, None));
    // 本体の既定の S-RANDOM 補正（SRandomCorrectionConfig::default）に対応する scheme。
    assert_eq!(SRandomCorrectionConfig::default(), SRandomCorrectionConfig::Lm120Hz);
    assert_eq!(
        options.s_random_scheme,
        SRandomScheme::from_correction(SRandomCorrectionConfig::default())
    );
    assert_eq!(options.s_random_scheme_2p, None);
    assert_eq!(DEFAULT_H_RANDOM_THRESHOLD_MS, 125);
    assert_eq!(options.h_random_threshold_ms, Some(125));
}

#[test]
fn battle_link_arm_arrange_some_overrides_and_none_keeps_player_setting() {
    let mut options = PlayStartOptions { arrange: ArrangeOption::RRandom, ..Default::default() };
    apply_armed_seed(&mut options, &armed(1, None));
    assert_eq!(options.arrange, ArrangeOption::RRandom);

    apply_armed_seed(&mut options, &armed(1, Some(ArrangeOption::HRandom)));
    assert_eq!(options.arrange, ArrangeOption::HRandom);
}

#[test]
fn battle_link_arm_arrange_string_parses_like_cli() {
    let mut state = LinkState::default();
    state.apply_command(LinkCommand::Arm {
        seed: 1,
        bms_random_seed: 2,
        arrange: Some("H-Random".into()),
        mirror: false,
        opponent: None,
        lr2_seed: None,
    });
    assert_eq!(state.armed.as_ref().unwrap().arrange, Some(ArrangeOption::HRandom));
    state.apply_command(LinkCommand::Arm {
        seed: 1,
        bms_random_seed: 2,
        arrange: None,
        mirror: false,
        opponent: None,
        lr2_seed: None,
    });
    assert_eq!(state.armed.as_ref().unwrap().arrange, None);
}

#[test]
fn battle_link_arrange_cli_names_round_trip_every_option() {
    let all = [
        ArrangeOption::Normal,
        ArrangeOption::Mirror,
        ArrangeOption::Random,
        ArrangeOption::RRandom,
        ArrangeOption::SRandom,
        ArrangeOption::Spiral,
        ArrangeOption::HRandom,
        ArrangeOption::AllScratch,
        ArrangeOption::RandomEx,
        ArrangeOption::SRandomEx,
        ArrangeOption::FRandom,
        ArrangeOption::MFRandom,
    ];
    for option in all {
        assert_eq!(arrange_from_cli(arrange_to_cli(option)), Some(option));
    }
    assert_eq!(arrange_from_cli("S-RANDOM"), Some(ArrangeOption::SRandom));
    assert_eq!(arrange_from_cli("no-such-arrange"), None);
}

#[test]
fn battle_link_cli_seed_takes_priority_over_armed_seed() {
    let mut options = PlayStartOptions::default();
    let before = (options.arrange_seed, options.bms_random_seed, options.arrange);
    assert!(!apply_armed_seed_unless_cli(
        &mut options,
        Some(&armed(0xab_cdef, Some(ArrangeOption::Mirror))),
        Some(7),
    ));
    assert_eq!((options.arrange_seed, options.bms_random_seed, options.arrange), before);
    assert_eq!(options.arrange_seed_2p, None);
}

#[test]
fn battle_link_disarm_leaves_play_start_options_untouched() {
    let mut state = LinkState::default();
    state.apply_command(LinkCommand::Arm {
        seed: 0xff_ffff_ffff,
        bms_random_seed: 9,
        arrange: Some("mirror".into()),
        mirror: false,
        opponent: None,
        lr2_seed: None,
    });
    let mut armed_options = PlayStartOptions::default();
    assert!(apply_armed_seed_unless_cli(&mut armed_options, state.armed.as_ref(), None));
    assert_eq!(armed_options.arrange_seed, Some(0xff_ffff));

    assert!(state.apply_command(LinkCommand::Disarm).is_none());
    assert!(state.armed.is_none());
    let mut options = PlayStartOptions {
        random_trainer_seed: Some(5),
        arrange: ArrangeOption::RRandom,
        ..Default::default()
    };
    let before = (
        options.arrange_seed,
        options.arrange_seed_2p,
        options.bms_random_seed,
        options.random_trainer_seed,
        options.arrange,
        options.arrange_2p,
        options.s_random_scheme,
        options.s_random_scheme_2p,
        options.h_random_threshold_ms,
        options.legacy_arrange_seed,
    );
    assert!(!apply_armed_seed_unless_cli(&mut options, state.armed.as_ref(), None));
    let after = (
        options.arrange_seed,
        options.arrange_seed_2p,
        options.bms_random_seed,
        options.random_trainer_seed,
        options.arrange,
        options.arrange_2p,
        options.s_random_scheme,
        options.s_random_scheme_2p,
        options.h_random_threshold_ms,
        options.legacy_arrange_seed,
    );
    assert_eq!(after, before);
    assert_eq!(options.random_trainer_seed, Some(5));
    assert_eq!(options.arrange, ArrangeOption::RRandom);
}

// ---------------------------------------------------------------------------
// 配置譜面 → notes / layout_hash
// ---------------------------------------------------------------------------

fn note(id: u32, lane: Lane, kind: NoteKind, time_us: i64) -> NoteEvent {
    NoteEvent {
        id: NoteId(id),
        lane,
        kind,
        tick: ChartTick(0),
        time: TimeUs(time_us),
        sound: None,
        layered_sounds: Vec::new(),
        damage: None,
    }
}

fn long_pair(lane: Lane, start_id: u32, end_id: u32, start_us: i64, end_us: i64) -> LongNotePair {
    LongNotePair {
        lane,
        style: LongNoteStyle::ChannelPair,
        mode: None,
        start_note_id: NoteId(start_id),
        end_note_id: NoteId(end_id),
        start_tick: ChartTick(0),
        end_tick: ChartTick(0),
        start_time: TimeUs(start_us),
        end_time: TimeUs(end_us),
        sound: None,
    }
}

fn playable(notes: Vec<NoteEvent>, long_notes: Vec<LongNotePair>) -> PlayableChart {
    let total_notes = notes.len() as u32;
    let mut lane_notes: [Vec<NoteEvent>; LANE_COUNT] = std::array::from_fn(|_| Vec::new());
    for note in notes {
        lane_notes[note.lane.index()].push(note);
    }
    PlayableChart {
        identity: ChartIdentity { file_md5: [0; 16], file_sha256: [0; 32] },
        metadata: ChartMetadata::default(),
        lane_notes,
        long_notes,
        bgm_events: Vec::new(),
        bga_events: Vec::new(),
        timing_events: Vec::new(),
        scroll_events: Vec::new(),
        speed_events: Vec::new(),
        judge_rank_events: Vec::new(),
        bgm_volume_events: Vec::new(),
        key_volume_events: Vec::new(),
        text_events: Vec::new(),
        bga_opacity_events: Vec::new(),
        bga_argb_events: Vec::new(),
        swbga_definitions: Vec::new(),
        bga_keybound_events: Vec::new(),
        bga_asset_by_bmp_key: std::collections::HashMap::new(),
        bar_lines: Vec::new(),
        sounds: Vec::new(),
        bga_assets: Vec::new(),
        total_notes,
        end_time: TimeUs(0),
    }
}

/// (id, time_us, lane, kind, end_time_us) の並び。
fn rows(notes: &[LayoutNote]) -> Vec<(u32, i64, u8, u8, i64)> {
    notes.iter().map(|n| (n.id, n.time_us, n.lane, n.kind, n.end_time_us)).collect()
}

const NO_EXCLUSION: [bool; LANE_COUNT] = [false; LANE_COUNT];

#[test]
fn battle_link_layout_long_note_is_one_note_with_end_time() {
    let chart = playable(
        vec![
            note(1, Lane::Key1, NoteKind::LongStart, 500_000),
            note(2, Lane::Key1, NoteKind::LongEnd, 1_500_000),
        ],
        vec![long_pair(Lane::Key1, 1, 2, 500_000, 1_500_000)],
    );
    let notes = layout_notes(&chart, &NO_EXCLUSION);
    assert_eq!(rows(&notes), [(1, 500_000, 1, 1, 1_500_000)]);
    assert_eq!(lane_count(&notes), 2);
    assert!(scratch_lanes(&notes).is_empty());
}

#[test]
fn battle_link_layout_excludes_mine_invisible_and_dummy_notes() {
    let chart = playable(
        vec![
            note(1, Lane::Key1, NoteKind::Tap, 1_000_000),
            note(2, Lane::Key2, NoteKind::Mine, 1_000_000),
            note(3, Lane::Key3, NoteKind::Invisible, 1_000_000),
            note(4, Lane::Key4, NoteKind::DummyTap, 1_000_000),
            note(5, Lane::Key5, NoteKind::DummyLongStart, 1_000_000),
            note(6, Lane::Key6, NoteKind::DummyLongEnd, 1_000_000),
            note(7, Lane::Key7, NoteKind::DummyMine, 1_000_000),
        ],
        Vec::new(),
    );
    let notes = layout_notes(&chart, &NO_EXCLUSION);
    assert_eq!(rows(&notes), [(1, 1_000_000, 1, 0, 0)]);
}

#[test]
fn battle_link_layout_orders_by_time_then_lane() {
    let chart = playable(
        vec![
            note(10, Lane::Key3, NoteKind::Tap, 2_000_000),
            note(11, Lane::Key1, NoteKind::Tap, 1_000_000),
            note(12, Lane::Key2, NoteKind::Tap, 1_000_000),
            note(13, Lane::Scratch, NoteKind::Tap, 1_000_000),
        ],
        Vec::new(),
    );
    let notes = layout_notes(&chart, &NO_EXCLUSION);
    assert_eq!(
        rows(&notes),
        [
            (13, 1_000_000, 0, 0, 0),
            (11, 1_000_000, 1, 0, 0),
            (12, 1_000_000, 2, 0, 0),
            (10, 2_000_000, 3, 0, 0),
        ]
    );
    assert_eq!(scratch_lanes(&notes), [0]);
    assert_eq!(lane_count(&notes), 4);
}

#[test]
fn battle_link_layout_skips_display_only_lanes() {
    let chart = playable(
        vec![
            note(1, Lane::Key1, NoteKind::Tap, 1_000_000),
            note(2, Lane::Key2, NoteKind::Tap, 1_000_000),
        ],
        Vec::new(),
    );
    let mut excluded = NO_EXCLUSION;
    excluded[Lane::Key2.index()] = true;
    assert_eq!(rows(&layout_notes(&chart, &excluded)), [(1, 1_000_000, 1, 0, 0)]);
}

#[test]
fn battle_link_layout_hash_matches_proto_and_ignores_note_ids() {
    let chart = playable(
        vec![
            note(1, Lane::Key1, NoteKind::Tap, 1_000_000),
            note(2, Lane::Key2, NoteKind::LongStart, 1_250_000),
        ],
        vec![long_pair(Lane::Key2, 2, 3, 1_250_000, 1_750_000)],
    );
    let notes = layout_notes(&chart, &NO_EXCLUSION);
    let hash = notes_layout_hash(&notes);
    assert_eq!(hash, bms_battle_proto::layout_hash(&notes));
    assert_eq!(hash.len(), 64);
    assert!(hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));

    // 同じ配置でノーツIDが違えば同じハッシュ。
    let renumbered = playable(
        vec![
            note(100, Lane::Key1, NoteKind::Tap, 1_000_000),
            note(200, Lane::Key2, NoteKind::LongStart, 1_250_000),
        ],
        vec![long_pair(Lane::Key2, 200, 300, 1_250_000, 1_750_000)],
    );
    assert_eq!(notes_layout_hash(&layout_notes(&renumbered, &NO_EXCLUSION)), hash);

    // 終点の時刻が違えばハッシュも違う。
    let shorter = playable(
        vec![
            note(1, Lane::Key1, NoteKind::Tap, 1_000_000),
            note(2, Lane::Key2, NoteKind::LongStart, 1_250_000),
        ],
        vec![long_pair(Lane::Key2, 2, 3, 1_250_000, 1_500_000)],
    );
    assert_ne!(notes_layout_hash(&layout_notes(&shorter, &NO_EXCLUSION)), hash);
}

// ---------------------------------------------------------------------------
// 判定の抽出
// ---------------------------------------------------------------------------

fn judged(sequence: u64, judge: Judge, affects_score: bool, advances: bool) -> SkinRuntimeEvent {
    SkinRuntimeEvent {
        sequence,
        kind: SkinRuntimeEventKind::Judgement(JudgementEvent {
            note_id: Some(NoteId(7)),
            lane: Lane::Key1,
            judge,
            side: TimingSide::Fast,
            delta: TimeUs(-1000),
            time: TimeUs(1_000_000),
            affects_score,
            advances_score: advances,
        }),
    }
}

fn input(sequence: u64) -> SkinRuntimeEvent {
    SkinRuntimeEvent {
        sequence,
        kind: SkinRuntimeEventKind::Input(InputEvent {
            lane: Lane::Key1,
            kind: InputKind::Press,
            time: TimeUs(1_000_000),
            source: InputSource::Human,
            device_kind: InputDeviceKind::Keyboard,
            scratch_direction: None,
        }),
    }
}

#[test]
fn battle_link_judge_codes_map_each_judge_and_side() {
    assert_eq!(judge_code(Judge::PGreat), 0);
    assert_eq!(judge_code(Judge::Great), 1);
    assert_eq!(judge_code(Judge::Good), 2);
    assert_eq!(judge_code(Judge::Bad), 3);
    assert_eq!(judge_code(Judge::Poor), 4);
    assert_eq!(judge_code(Judge::EmptyPoor), 5);

    assert_eq!(side_code(TimingSide::Fast, -1500), 1);
    assert_eq!(side_code(TimingSide::Slow, 1500), 2);
    // ちょうど（delta 0）は側によらず 0。
    assert_eq!(side_code(TimingSide::Fast, 0), 0);
    assert_eq!(side_code(TimingSide::Slow, 0), 0);
}

#[test]
fn battle_link_judge_event_carries_fields_from_judgement() {
    let event = JudgementEvent {
        note_id: Some(NoteId(7)),
        lane: Lane::Key3,
        judge: Judge::Bad,
        side: TimingSide::Fast,
        delta: TimeUs(-1500),
        time: TimeUs(2_000_000),
        affects_score: true,
        advances_score: true,
    };
    let mapped = judge_event(9, &event);
    assert_eq!(
        (
            mapped.seq,
            mapped.time_us,
            mapped.lane,
            mapped.judge,
            mapped.side,
            mapped.delta_us,
            mapped.advances,
            mapped.note_id,
        ),
        (9, 2_000_000, 3, 3, 1, -1500, true, Some(7))
    );
}

#[test]
fn battle_link_judge_sequencer_ignores_input_events() {
    let mut sequencer = JudgeSequencer::default();
    let events = vec![input(0), judged(1, Judge::PGreat, true, true), input(2)];
    let sent = sequencer.extract(&events);
    assert_eq!(sent.iter().map(|e| (e.seq, e.judge)).collect::<Vec<_>>(), [(1, 0)]);
}

#[test]
fn battle_link_judge_sequencer_skips_seen_sequences_across_calls() {
    let mut sequencer = JudgeSequencer::default();
    // 2回目の呼び出しは同じ履歴を含む。sequence 1 の判定は影響しないので、
    // 前回見た位置（0..=1）は再送せず、新しい 2 だけを送る。
    let first = vec![judged(0, Judge::Great, false, false), judged(1, Judge::Good, true, true)];
    assert_eq!(sequencer.extract(&first).iter().map(|e| e.seq).collect::<Vec<_>>(), [1]);
    let second = vec![
        judged(0, Judge::Great, false, false),
        judged(1, Judge::Good, true, true),
        judged(2, Judge::Poor, true, true),
    ];
    let sent = sequencer.extract(&second);
    assert_eq!(
        sent.iter().map(|e| (e.seq, e.judge, e.advances)).collect::<Vec<_>>(),
        [(2, 4, true)]
    );
    // 履歴が変わらなければ何も送らない。
    assert!(sequencer.extract(&second).is_empty());
}

#[test]
fn battle_link_judge_sequencer_empty_poor_is_code_5_without_advance() {
    let mut sequencer = JudgeSequencer::default();
    let sent = sequencer.extract(&[judged(4, Judge::EmptyPoor, true, false)]);
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0].judge, sent[0].advances), (5, false));
}

// ---------------------------------------------------------------------------
// 相手の結果
// ---------------------------------------------------------------------------

#[test]
fn battle_link_opponent_result_target_is_final_ex_of_opponent() {
    let mut track = PlayTrack::new(3);
    // PG GR BAD: EX = 2 + 1.
    track.append_at(0, &[0, 1, 3]);
    let opponent = OpponentState { name: "rival".into(), self_name: None, track };
    let mut target = Some(999);
    let mut name = "old".to_string();
    apply_opponent_to_result(&opponent, &mut target, &mut name);
    assert_eq!(target, Some(3));
    assert_eq!(name, "rival");
}

#[test]
fn battle_link_opponent_result_without_judges_is_zero() {
    let opponent =
        OpponentState { name: "rival".into(), self_name: None, track: PlayTrack::new(3) };
    let mut target = None;
    let mut name = String::new();
    apply_opponent_to_result(&opponent, &mut target, &mut name);
    assert_eq!(target, Some(0));
}

// ---------------------------------------------------------------------------
// 模擬サーバーとの通信（既存テストにない確認）
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn battle_link_client_protocol_mismatch_disconnects() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = BattleLinkClient::spawn_url(link_url(port), Duration::from_millis(50)).unwrap();
    let wait_inbound = |client: &BattleLinkClient| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(message) = client.try_recv() {
                return message;
            }
            assert!(Instant::now() < deadline, "no message from the link task");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let (tcp, _) = listener.accept().await.unwrap();
    let mut server = accept_async(tcp).await.unwrap();
    let hello = server.next().await.unwrap().unwrap();
    let hello: LinkEvent = serde_json::from_str(hello.to_text().unwrap()).unwrap();
    assert_eq!(hello, hello_event());
    assert_eq!(tokio::task::block_in_place(|| wait_inbound(&client)), Inbound::Connected);

    // protocol が違う hello を返すと、クライアントは切断し、切断を1回通知する。
    let mismatched = serde_json::json!({
        "type": "hello",
        "protocol": PROTOCOL + 1,
        "app": "bmz-battle",
        "version": "0",
    });
    server.send(Message::Text(mismatched.to_string())).await.unwrap();
    assert_eq!(tokio::task::block_in_place(|| wait_inbound(&client)), Inbound::Disconnected);
    // サーバー側では Close を受け取る（またはストリームが終わる）。
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match server.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "client did not close the socket after a protocol mismatch");
    drop(client);
}

#[test]
fn battle_link_command_hello_with_matching_protocol_is_not_state() {
    // 接続後の hello は状態を変えない（client側で読み捨てる）。
    let mut state = LinkState::default();
    assert!(
        state
            .apply_command(LinkCommand::Hello {
                protocol: PROTOCOL,
                app: "bmz-battle".into(),
                version: "0".into(),
            })
            .is_none()
    );
    assert!(state.armed.is_none());
    assert!(state.opponent.is_none());
}
