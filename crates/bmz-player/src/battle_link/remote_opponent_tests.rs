//! docs/battle.md 11節: 2P側への相手表示の判断と、判定の渡し直し。

use super::*;
use crate::config::app_config::AppConfig;
use crate::config::profile_config::KeyModeConversionConfig;
use crate::screens::play_start::play_session_options_from_start;
use crate::select_options::DoubleOption;

fn context(source_key_mode: KeyMode) -> RemoteOpponentContext {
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

#[test]
fn battle_link_remote_opponent_applies_to_armed_sp_play_only() {
    for key_mode in [KeyMode::K7, KeyMode::K5] {
        let mut options = PlayStartOptions::default();
        assert!(apply_remote_opponent(&mut options, &context(key_mode)));
        assert_eq!(options.session_mode, SessionMode::GBattle);
        assert!(options.battle_target.as_ref().is_some_and(BattleTarget::is_remote));
        // Calling again changes nothing.
        assert!(apply_remote_opponent(&mut options, &context(key_mode)));
        assert_eq!(options.session_mode, SessionMode::GBattle);
    }
    let ineligible = [
        RemoteOpponentContext { armed: false, ..context(KeyMode::K7) },
        RemoteOpponentContext { enabled: false, ..context(KeyMode::K7) },
        RemoteOpponentContext { in_course: true, ..context(KeyMode::K7) },
        context(KeyMode::K14),
        context(KeyMode::K9),
    ];
    for context in ineligible {
        let mut options = PlayStartOptions::default();
        assert!(!apply_remote_opponent(&mut options, &context));
        assert_eq!(options.session_mode, SessionMode::Normal);
        assert!(options.battle_target.is_none());
    }
    let mut dbattle =
        PlayStartOptions { double_option: DoubleOption::Battle, ..PlayStartOptions::default() };
    assert!(!apply_remote_opponent(&mut dbattle, &context(KeyMode::K7)));
    let mut converted = PlayStartOptions {
        key_mode_conversion: KeyModeConversionConfig::SevenToNine,
        ..PlayStartOptions::default()
    };
    assert!(!apply_remote_opponent(&mut converted, &context(KeyMode::K7)));
    for session_mode in [SessionMode::Practice, SessionMode::Autoplay, SessionMode::AutoplayBattle]
    {
        let mut options = PlayStartOptions { session_mode, ..PlayStartOptions::default() };
        assert!(!apply_remote_opponent(&mut options, &context(KeyMode::K7)));
        assert_eq!(options.session_mode, session_mode);
    }
}

#[test]
fn battle_link_remote_opponent_is_dropped_when_no_longer_eligible() {
    let mut options = PlayStartOptions::default();
    assert!(apply_remote_opponent(&mut options, &context(KeyMode::K7)));
    let disarmed = RemoteOpponentContext { armed: false, ..context(KeyMode::K7) };
    assert!(!apply_remote_opponent(&mut options, &disarmed));
    assert_eq!(options.session_mode, SessionMode::Normal);
    assert!(options.battle_target.is_none());
}

#[test]
fn battle_link_remote_opponent_session_options_reuse_the_players_arrangement() {
    let mut options = PlayStartOptions {
        arrange: ArrangeOption::Random,
        arrange_seed: Some(11),
        arrange_seed_2p: Some(22),
        bms_random_seed: Some(33),
        ..PlayStartOptions::default()
    };
    assert!(apply_remote_opponent(&mut options, &context(KeyMode::K7)));
    let session_options = play_session_options_from_start(&AppConfig::default(), options);
    assert_eq!(session_options.session_mode, SessionMode::GBattle);
    assert!(session_options.remote_battle_opponent);
    assert_eq!(session_options.bms_random_seed, Some(33));
    let opponent = session_options.battle_opponent.expect("opponent options");
    assert!(opponent.replay_player.is_none());
    assert_eq!(opponent.arrange, ArrangeOption::Random);
    assert_eq!(opponent.arrange_seed, Some(11));
    assert_eq!(opponent.arrange_seed_2p, Some(22));
    assert_eq!(opponent.packed_seed, None);
}

#[test]
fn battle_link_opponent_events_are_kept_since_begin_and_capped() {
    let mut state = LinkState::default();
    let begin = |state: &mut LinkState| {
        state.apply_command(LinkCommand::OpponentBegin {
            name: "x".into(),
            total_notes: 1,
            self_name: None,
        });
    };
    begin(&mut state);
    state.apply_command(LinkCommand::OpponentEvents { events: vec![wire(1, Some(1))] });
    state.apply_command(LinkCommand::OpponentEvents { events: vec![wire(2, None)] });
    assert_eq!(state.opponent_events.len(), 2);
    begin(&mut state);
    assert!(state.opponent_events.is_empty());
    state.apply_command(LinkCommand::OpponentEvents { events: vec![wire(1, Some(1)); 3] });
    state.apply_command(LinkCommand::OpponentEnd);
    assert!(state.opponent_events.is_empty());

    let mut buffer = OpponentEventBuffer::default();
    buffer.push(vec![wire(0, None); OPPONENT_EVENT_CAP - 1]);
    buffer.push(vec![wire(0, None); 5]);
    assert_eq!(buffer.len(), OPPONENT_EVENT_CAP);
}

#[test]
fn battle_link_opponent_events_redeliver_from_the_start_and_retry_same_position() {
    let mut buffer = OpponentEventBuffer::default();
    buffer.push(vec![wire(1, Some(1)), wire(2, Some(2))]);

    let mut first = Vec::new();
    assert!(buffer.deliver(|d| {
        first = d.events;
        true
    }));
    assert_eq!(first.len(), 2);
    assert!(!buffer.deliver(|_| panic!("nothing left to deliver")));

    buffer.push(vec![wire(3, Some(3))]);
    // Rejected by the gameplay queue: the same position is offered again.
    let mut rejected = Vec::new();
    assert!(!buffer.deliver(|d| {
        rejected = d.events;
        false
    }));
    assert_eq!(buffer.delivered(), 2);
    let mut retried = Vec::new();
    assert!(buffer.deliver(|d| {
        retried = d.events;
        true
    }));
    assert_eq!(rejected, retried);
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].time_us, 3);

    // A new play (quick retry) starts over from index 0.
    buffer.restart();
    let mut all = Vec::new();
    assert!(buffer.deliver(|d| {
        assert!(!d.clear);
        all = d.events;
        true
    }));
    assert_eq!(all.len(), 3);
}

#[test]
fn battle_link_opponent_end_asks_the_game_thread_to_drop_its_queue() {
    let mut buffer = OpponentEventBuffer::default();
    buffer.push(vec![wire(1, Some(1))]);
    assert!(buffer.deliver(|_| true));
    buffer.invalidate();
    assert!(!buffer.deliver(|d| {
        assert!(d.clear && d.events.is_empty());
        false
    }));
    assert!(buffer.deliver(|d| d.clear));
    assert!(!buffer.deliver(|_| panic!("clear is delivered once")));
}
