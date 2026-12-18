//! docs/battle.md 11.6 の B2（変換）・B7・B8 の受け入れ確認（bmz-player 側）。
//! 期待値は仕様と判定の定義から手で求めています。

use super::*;
use bms_battle_proto::{JudgeEvent, LinkCommand};
use bmz_core::lane::KeyMode;
use bmz_gameplay::session::RemoteOpponentEvent;

use crate::config::app_config::AppConfig;
use crate::config::profile_config::KeyModeConversionConfig;
use crate::screens::play_start::{
    BattleTarget, BattleTargetPlayback, PlayStartOptions, SeedScheme,
    play_session_options_from_start,
};
use crate::select_options::DoubleOption;

fn ctx(source_key_mode: KeyMode) -> RemoteOpponentContext {
    RemoteOpponentContext { armed: true, enabled: true, in_course: false, source_key_mode }
}

fn wire(time_us: i64, note_id: Option<u32>) -> JudgeEvent {
    JudgeEvent {
        seq: 0,
        time_us,
        lane: 1,
        judge: 0,
        side: 2,
        delta_us: 1,
        advances: note_id.is_some(),
        note_id,
    }
}

fn deliver_once(buffer: &mut OpponentEventBuffer) -> RemoteDelivery {
    let mut got = None;
    assert!(buffer.deliver(|delivery| {
        got = Some(delivery);
        true
    }));
    got.expect("delivered")
}

// B7: 対象のプレイ（arm中・設定オン・7鍵 / 5鍵のSP・通常のセッション）は G-BATTLE 表示と Remote の相手になる。
#[test]
fn b7_sp_seven_and_five_key_play_becomes_g_battle_with_a_remote_opponent() {
    for key_mode in [KeyMode::K7, KeyMode::K5] {
        let mut options = PlayStartOptions::default();
        assert!(remote_opponent_eligible(&options, &ctx(key_mode)), "{key_mode:?}: eligible");
        assert!(apply_remote_opponent(&mut options, &ctx(key_mode)), "{key_mode:?}: applied");
        assert_eq!(options.session_mode, SessionMode::GBattle);
        assert!(options.session_mode.uses_battle_skin(), "G-BATTLE presentation");
        let target = options.battle_target.as_ref().expect("remote target");
        assert!(target.is_remote());
        assert!(matches!(target.playback, BattleTargetPlayback::Remote));
        assert!(remote_opponent_eligible(&options, &ctx(key_mode)), "still eligible after apply");
    }
}

// B7: 設定オフ・arm なし・DP（10K / 14K）・9K・コース・DP用のオプション・鍵盤数変換・練習・全自動・
// autoplay フラグが立つプレイは、表示も相手も変えない。
#[test]
fn b7_other_plays_keep_the_normal_presentation_and_get_no_remote_opponent() {
    let cases: Vec<(&str, PlayStartOptions, RemoteOpponentContext)> = vec![
        (
            "setting off",
            PlayStartOptions::default(),
            RemoteOpponentContext { enabled: false, ..ctx(KeyMode::K7) },
        ),
        (
            "not armed",
            PlayStartOptions::default(),
            RemoteOpponentContext { armed: false, ..ctx(KeyMode::K7) },
        ),
        (
            "in a course",
            PlayStartOptions::default(),
            RemoteOpponentContext { in_course: true, ..ctx(KeyMode::K7) },
        ),
        ("10K (DP)", PlayStartOptions::default(), ctx(KeyMode::K10)),
        ("14K (DP)", PlayStartOptions::default(), ctx(KeyMode::K14)),
        ("9K", PlayStartOptions::default(), ctx(KeyMode::K9)),
        (
            "DP battle option on 7K",
            PlayStartOptions { double_option: DoubleOption::Battle, ..Default::default() },
            ctx(KeyMode::K7),
        ),
        (
            "SP to DP conversion on 5K",
            PlayStartOptions {
                key_mode_conversion: KeyModeConversionConfig::SpToDp,
                ..Default::default()
            },
            ctx(KeyMode::K5),
        ),
        (
            "7 to 9 conversion",
            PlayStartOptions {
                key_mode_conversion: KeyModeConversionConfig::SevenToNine,
                ..Default::default()
            },
            ctx(KeyMode::K7),
        ),
        (
            "practice",
            PlayStartOptions { session_mode: SessionMode::Practice, ..Default::default() },
            ctx(KeyMode::K7),
        ),
        (
            "autoplay",
            PlayStartOptions { session_mode: SessionMode::Autoplay, ..Default::default() },
            ctx(KeyMode::K7),
        ),
        (
            "autoplay battle",
            PlayStartOptions { session_mode: SessionMode::AutoplayBattle, ..Default::default() },
            ctx(KeyMode::K7),
        ),
        (
            "autoplay flag",
            PlayStartOptions { autoplay: true, ..Default::default() },
            ctx(KeyMode::K7),
        ),
    ];
    for (label, mut options, context) in cases {
        let before = options.session_mode;
        assert!(!remote_opponent_eligible(&options, &context), "{label}: eligible");
        assert!(!apply_remote_opponent(&mut options, &context), "{label}: applied");
        assert_eq!(options.session_mode, before, "{label}: session mode changed");
        assert!(options.battle_target.is_none(), "{label}: a target was added");
    }
}

// B7: G-BATTLE の相手（KEY4）やライバル（KEY7）を明示したプレイは、その相手をそのまま使う。
#[test]
fn b7_explicit_g_battle_or_rival_target_is_not_replaced_by_the_remote_opponent() {
    let seed_target = || BattleTarget {
        provider: "ir".to_string(),
        score_id: "score".to_string(),
        player_id: "player".to_string(),
        player_name: "rival".to_string(),
        rank: 1,
        ex_score: 100,
        gauge: None,
        playback: BattleTargetPlayback::Seed {
            arrange: ArrangeOption::Normal,
            arrange_2p: ArrangeOption::Normal,
            double_option: DoubleOption::Off,
            packed_seed: Some(1),
            seed_scheme: SeedScheme::Lr2,
        },
    };

    let mut gbattle = PlayStartOptions {
        session_mode: SessionMode::GBattle,
        battle_target: Some(seed_target()),
        ..Default::default()
    };
    assert!(!apply_remote_opponent(&mut gbattle, &ctx(KeyMode::K7)));
    assert_eq!(gbattle.session_mode, SessionMode::GBattle);
    let kept = gbattle.battle_target.as_ref().expect("explicit G-BATTLE target kept");
    assert_eq!(kept.player_name, "rival");
    assert!(!kept.is_remote());

    let mut rival = PlayStartOptions { battle_target: Some(seed_target()), ..Default::default() };
    assert!(!apply_remote_opponent(&mut rival, &ctx(KeyMode::K5)));
    assert_eq!(rival.session_mode, SessionMode::Normal);
    let kept = rival.battle_target.as_ref().expect("rival target kept");
    assert_eq!(kept.player_name, "rival");
    assert!(!kept.is_remote());
}

// B7: 2P側表示の判断は設定（AppConfig）を書き換えない。既定値は表示オン。
#[test]
fn b7_applying_the_remote_opponent_leaves_the_app_config_unchanged() {
    assert!(AppConfig::default().battle_link_opponent_side, "default is on");
    let config = AppConfig::default();
    let before = toml::to_string(&config).expect("serialize config");

    let mut options = PlayStartOptions::default();
    assert!(apply_remote_opponent(&mut options, &ctx(KeyMode::K7)));
    let session = play_session_options_from_start(&config, options);
    assert_eq!(session.session_mode, SessionMode::GBattle);

    assert_eq!(toml::to_string(&config).expect("serialize config"), before);
}

// B2（変換）: linkの opponent_events の各判定は、フィールドを変えずに相手の待ち行列へ入る。空POORを含む。
#[test]
fn b2_link_opponent_events_keep_every_field_including_the_empty_poor() {
    let normal = JudgeEvent {
        seq: 1,
        time_us: 1_000_000,
        lane: 3,
        judge: 4,
        side: 1,
        delta_us: 12,
        advances: true,
        note_id: Some(u32::MAX),
    };
    let empty = JudgeEvent {
        seq: 999,
        time_us: 1_500_000,
        lane: 1,
        judge: 5,
        side: 2,
        delta_us: -7,
        advances: false,
        note_id: None,
    };
    let mut state = LinkState::default();
    let unhandled =
        state.apply_command(LinkCommand::OpponentEvents { events: vec![normal, empty] });
    assert!(unhandled.is_none(), "opponent_events is kept in LinkState, not passed on");
    assert_eq!(state.opponent_events.len(), 2);

    let delivered = deliver_once(&mut state.opponent_events);
    assert_eq!(
        delivered.events,
        vec![
            RemoteOpponentEvent {
                time_us: 1_000_000,
                lane: 3,
                judge: 4,
                side: 1,
                delta_us: 12,
                advances: true,
                note_id: Some(u32::MAX),
            },
            RemoteOpponentEvent {
                time_us: 1_500_000,
                lane: 1,
                judge: 5,
                side: 2,
                delta_us: -7,
                advances: false,
                note_id: None,
            },
        ]
    );
}

// B8: 渡し位置。restart で先頭へ戻り、受け付けられた渡しで進み、拒否された渡しは位置を変えない。
#[test]
fn b8_delivery_cursor_restart_rewinds_and_accepted_delivery_advances() {
    let mut buffer = OpponentEventBuffer::default();
    buffer.push(vec![wire(1, Some(1)), wire(2, Some(2))]);
    assert_eq!(buffer.delivered(), 0);

    let first = deliver_once(&mut buffer);
    assert!(!first.clear);
    assert_eq!(first.events.iter().map(|e| e.time_us).collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(buffer.delivered(), 2, "an accepted delivery advances the cursor");
    assert!(!buffer.deliver(|_| panic!("nothing new to deliver")));

    buffer.restart();
    assert_eq!(buffer.delivered(), 0, "restart rewinds to the first event");
    let again = deliver_once(&mut buffer);
    assert_eq!(again.events, first.events, "a new play gets the whole buffer again");
    assert!(!again.clear);
}

// B8: opponent_begin / opponent_end（invalidate）で保持が消え、判定スレッドへの clear は1回だけ渡る。
// invalidate より後に届いた判定だけが渡る。
#[test]
fn b8_invalidate_drops_earlier_events_and_only_later_ones_are_delivered() {
    let mut buffer = OpponentEventBuffer::default();
    buffer.push(vec![wire(1, Some(1))]);
    assert_eq!(deliver_once(&mut buffer).events.len(), 1);

    buffer.invalidate();
    assert_eq!(buffer.len(), 0);
    assert_eq!(buffer.delivered(), 0);
    buffer.push(vec![wire(5, Some(5))]);

    let after = deliver_once(&mut buffer);
    assert!(after.clear, "the game thread drops its queue first");
    assert_eq!(after.events.iter().map(|e| e.time_us).collect::<Vec<_>>(), vec![5]);
    assert!(!buffer.deliver(|_| panic!("clear and events are delivered once")));
}

// B8: clear を含む渡しが拒否されたら、次の渡しで同じ内容（clear と同じ判定）をもう一度渡す。
#[test]
fn b8_rejected_clear_delivery_is_offered_again_with_the_same_events() {
    let mut buffer = OpponentEventBuffer::default();
    buffer.invalidate();
    buffer.push(vec![wire(7, Some(7))]);

    let mut rejected = None;
    assert!(!buffer.deliver(|delivery| {
        rejected = Some(delivery);
        false
    }));
    assert_eq!(buffer.delivered(), 0, "a rejected delivery does not move the cursor");

    let accepted = deliver_once(&mut buffer);
    assert_eq!(Some(accepted.clone()), rejected);
    assert!(accepted.clear);
    assert_eq!(accepted.events.len(), 1);
}

// B8: 200,000 件の上限。超えたぶんは捨て、先に届いた判定を残す。
#[test]
fn b8_cap_keeps_the_earliest_arrivals_and_drops_the_rest() {
    let mut buffer = OpponentEventBuffer::default();
    let fill = OPPONENT_EVENT_CAP as i64 - 1;
    buffer.push((0..fill).map(|t| wire(t, None)).collect());
    buffer.push(vec![wire(900_000, None), wire(900_001, None)]);
    assert_eq!(buffer.len(), OPPONENT_EVENT_CAP);
    buffer.push(vec![wire(900_002, None)]);
    assert_eq!(buffer.len(), OPPONENT_EVENT_CAP);

    let delivered = deliver_once(&mut buffer);
    assert_eq!(delivered.events.len(), OPPONENT_EVENT_CAP);
    assert_eq!(delivered.events[OPPONENT_EVENT_CAP - 2].time_us, fill - 1);
    assert_eq!(delivered.events[OPPONENT_EVENT_CAP - 1].time_us, 900_000);
}

// B8: 切断（reset）で保持と渡し位置がなくなり、次の渡しは clear になる。
#[test]
fn b8_disconnect_reset_clears_the_held_events() {
    let mut state = LinkState::default();
    state.apply_command(LinkCommand::OpponentEvents { events: vec![wire(1, Some(1))] });
    assert_eq!(state.opponent_events.len(), 1);
    state.reset();
    assert_eq!(state.opponent_events.len(), 0);
    let delivered = deliver_once(&mut state.opponent_events);
    assert!(delivered.clear);
    assert!(delivered.events.is_empty());
}
