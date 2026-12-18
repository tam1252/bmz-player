//! M6 (bmz-player, Battle Link side): `hello` advertises `options` and `arm_mirror`, the
//! `arm` keeps `mirror` and `opponent` in the link state, and an unreadable opponent
//! arrangement counts as unknown (docs/battle.md 17.3, 17.5, 17.6).
//! The `options` sending itself (on connect and on change) needs the live client and is not
//! reachable from here; see the report.
//! Names start with `battle_link_`.

use super::*;
use bms_battle_proto::{ArmOpponent, LinkCommand, LinkEvent, cap};

use crate::select_options::ArrangeOption;

fn arm(mirror: bool, opponent: Option<ArmOpponent>) -> LinkCommand {
    LinkCommand::Arm {
        seed: 11,
        bms_random_seed: 22,
        arrange: Some("random".into()),
        mirror,
        opponent,
        lr2_seed: None,
    }
}

#[test]
fn battle_link_hello_advertises_options_and_arm_mirror() {
    let LinkEvent::Hello { caps, .. } = hello_event() else {
        panic!("hello_event must be a hello");
    };
    assert!(caps.iter().any(|c| c == cap::OPTIONS), "caps: {caps:?}");
    assert!(caps.iter().any(|c| c == cap::ARM_MIRROR), "caps: {caps:?}");
    assert!(caps.iter().any(|c| c == "options"));
    assert!(caps.iter().any(|c| c == "arm_mirror"));
}

#[test]
fn battle_link_arm_keeps_mirror_and_opponent_arrangement() {
    let mut state = LinkState::default();
    state.apply_command(arm(true, Some(ArmOpponent { arrange: "s-random".into(), mirror: true })));
    let armed = state.armed.as_ref().expect("armed");
    assert!(armed.mirror);
    assert_eq!(
        armed.opponent,
        Some(ArmedOpponent { arrange: ArrangeOption::SRandom, mirror: true })
    );
}

#[test]
fn battle_link_arm_without_mirror_fields_is_unmirrored() {
    let mut state = LinkState::default();
    state.apply_command(arm(false, None));
    let armed = state.armed.as_ref().expect("armed");
    assert!(!armed.mirror);
    assert_eq!(armed.opponent, None);
}

#[test]
fn battle_link_arm_unreadable_opponent_arrangement_is_unknown() {
    let mut state = LinkState::default();
    state.apply_command(arm(
        true,
        Some(ArmOpponent { arrange: "not-an-option".into(), mirror: true }),
    ));
    let armed = state.armed.as_ref().expect("armed");
    assert!(armed.mirror, "the own mirror is kept");
    assert_eq!(armed.opponent, None, "an unreadable opponent arrangement is treated as unknown");
}

#[test]
fn battle_link_options_event_uses_the_cli_spelling() {
    assert_eq!(arrange_to_cli(ArrangeOption::SRandom), "s-random");
    assert_eq!(arrange_to_cli(ArrangeOption::Random), "random");
    let event = LinkEvent::Options { arrange: arrange_to_cli(ArrangeOption::SRandom).to_string() };
    assert_eq!(serde_json::to_value(&event).unwrap()["arrange"], "s-random");
}

/// M4 (link side): `arm.opponent` and `arm.mirror` reach the play's options as the remote
/// opponent's layout and the own side mirror.
#[test]
fn battle_link_arm_opponent_reaches_the_play_options() {
    let mut state = LinkState::default();
    state.apply_command(arm(true, Some(ArmOpponent { arrange: "s-random".into(), mirror: true })));
    let mut options = PlayStartOptions::default();
    assert!(apply_armed_seed_unless_cli(&mut options, state.armed.as_ref(), None));
    assert!(options.side_mirror);
    let remote = options.remote_opponent.expect("the opponent layout");
    assert_eq!(remote.arrange, ArrangeOption::SRandom);
    assert!(remote.mirror);
}

#[test]
fn battle_link_arm_without_opponent_has_no_remote_layout() {
    let mut state = LinkState::default();
    state.apply_command(arm(false, None));
    let mut options = PlayStartOptions::default();
    assert!(apply_armed_seed_unless_cli(&mut options, state.armed.as_ref(), None));
    assert!(!options.side_mirror);
    assert_eq!(options.remote_opponent, None);
}
