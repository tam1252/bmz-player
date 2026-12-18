//! docs/battle.md 14.4 F2-F4: the held start (section 14.2) as a pure state machine.
//! Names start with `battle_link_` / `f2_` / `f3_` / `f4_` so that
//! `cargo test -p bmz-player --locked battle_link` runs them.

use super::*;
use bms_battle_proto::LinkCommand;

/// The lead used by the host (docs/battle.md 14.3) and the clamp bounds of section 14.2.
const HOST_LEAD_MS: u32 = 2000;

fn held(now: Instant) -> StartHold {
    let mut hold = StartHold::default();
    hold.begin(42, now);
    hold
}

// F2: a held play does not proceed at the READY gate, and `start_ready` goes out exactly once.

#[test]
fn f2_held_play_does_not_proceed_and_sends_start_ready_once() {
    let now = Instant::now();
    let mut hold = held(now);
    assert_eq!(hold.at_ready_gate(now), ReadyGate::Hold { send_ready: Some(42) });
    // START / SELECT pressed again, or the gate is polled every frame: never proceeds, and the
    // `start_ready` is never sent a second time.
    for frame in 1..=600 {
        let later = now + Duration::from_millis(16 * frame);
        assert_eq!(
            hold.at_ready_gate(later),
            ReadyGate::Hold { send_ready: None },
            "frame {frame}"
        );
    }
    assert!(hold.is_holding());
    assert!(!hold.forces_ready());
    assert_eq!(hold.lead_us(), None);
}

#[test]
fn f2_start_ready_carries_the_request_id_of_its_start_chart() {
    let now = Instant::now();
    let mut hold = StartHold::default();
    hold.begin(u64::MAX - 1, now);
    assert_eq!(hold.at_ready_gate(now), ReadyGate::Hold { send_ready: Some(u64::MAX - 1) });
}

// F3: `release_start` clamps the lead to 500..=5000 ms; expiry and link loss keep the skin value.

#[test]
fn f3_release_start_lead_is_clamped_to_500_to_5000_ms() {
    let cases: [(u32, i64); 7] = [
        (0, 500_000),
        (499, 500_000),
        (500, 500_000),
        (2000, 2_000_000),
        (5000, 5_000_000),
        (5001, 5_000_000),
        (u32::MAX, 5_000_000),
    ];
    for (lead_ms, expected_us) in cases {
        let now = Instant::now();
        let mut hold = held(now);
        assert!(hold.release(lead_ms), "release({lead_ms}) must release a held start");
        assert_eq!(hold.lead_us(), Some(expected_us), "lead_ms {lead_ms}");
        assert_eq!(hold.at_ready_gate(now), ReadyGate::Proceed, "lead_ms {lead_ms}");
        assert!(hold.forces_ready(), "a tool release forces READY (lead_ms {lead_ms})");
        hold.finish();
        assert_eq!(hold.lead_us(), None, "finish() drops the lead");
        assert!(!hold.forces_ready());
    }
}

#[test]
fn f3_host_lead_of_2000_ms_is_used_as_is() {
    let now = Instant::now();
    let mut hold = held(now);
    assert!(hold.release(HOST_LEAD_MS));
    assert_eq!(hold.lead_us(), Some(2_000_000));
}

#[test]
fn f3_release_is_only_once_per_hold() {
    let now = Instant::now();
    let mut hold = held(now);
    assert!(hold.release(2000));
    assert!(!hold.release(3000), "a second release changes nothing");
    assert_eq!(hold.lead_us(), Some(2_000_000));
}

#[test]
fn f3_thirty_second_expiry_proceeds_with_the_skin_lead_and_does_not_force_ready() {
    let now = Instant::now();
    let mut hold = held(now);
    let just_before = now + START_HOLD_TIMEOUT - Duration::from_millis(1);
    assert!(!hold.expire(just_before), "not expired one millisecond early");
    assert!(hold.is_holding());

    let at_limit = now + START_HOLD_TIMEOUT;
    assert!(hold.expire(at_limit), "expires at 30 s");
    assert_eq!(hold.at_ready_gate(at_limit), ReadyGate::Proceed);
    assert_eq!(hold.lead_us(), None, "skin PLAYSTART is used");
    assert!(!hold.forces_ready(), "START / SELECT still hold READY back");
}

#[test]
fn f3_expiry_through_the_ready_gate_also_proceeds() {
    let now = Instant::now();
    let mut hold = held(now);
    assert_eq!(
        hold.at_ready_gate(now + Duration::from_secs(29)),
        ReadyGate::Hold { send_ready: Some(42) }
    );
    assert_eq!(hold.at_ready_gate(now + START_HOLD_TIMEOUT), ReadyGate::Proceed);
    assert_eq!(hold.lead_us(), None);
    assert!(!hold.forces_ready());
}

#[test]
fn f3_link_loss_or_setting_off_releases_with_the_skin_lead() {
    let now = Instant::now();
    let mut hold = held(now);
    assert!(hold.release_default(), "link loss releases a held start");
    assert_eq!(hold.at_ready_gate(now), ReadyGate::Proceed);
    assert_eq!(hold.lead_us(), None);
    assert!(!hold.forces_ready());

    let mut state = LinkState::default();
    state.start_hold.begin(9, now);
    state.reset();
    assert!(!state.start_hold.is_holding(), "LinkState::reset drops the hold");
    assert_eq!(state.start_hold.lead_us(), None);
    assert!(!state.start_hold.forces_ready());
}

#[test]
fn f3_release_start_command_through_link_state_uses_the_clamped_lead() {
    let now = Instant::now();
    let mut state = LinkState::default();
    state.start_hold.begin(5, now);
    assert!(state.apply_command(LinkCommand::ReleaseStart { lead_ms: 9999 }).is_none());
    assert_eq!(state.start_hold.lead_us(), Some(5_000_000));
    assert!(state.start_hold.forces_ready());
}

// F4: no hold unless `begin` was called (start_chart with hold false, quick retry, normal play).

#[test]
fn f4_without_begin_the_gate_never_waits_and_nothing_is_sent() {
    let now = Instant::now();
    let mut hold = StartHold::default();
    assert!(!hold.is_holding());
    assert_eq!(hold.at_ready_gate(now), ReadyGate::Proceed);
    assert_eq!(hold.at_ready_gate(now + Duration::from_secs(60)), ReadyGate::Proceed);
    assert!(!hold.expire(now + START_HOLD_TIMEOUT), "nothing to expire");
    assert!(!hold.release(2000), "release_start without a hold changes nothing");
    assert_eq!(hold.lead_us(), None);
    assert!(!hold.forces_ready());
}

#[test]
fn f4_start_chart_without_hold_does_not_touch_the_hold_state() {
    let mut state = LinkState::default();
    let command =
        LinkCommand::StartChart { request_id: 3, sha256: "ab".repeat(32), md5: None, hold: false };
    // StartChart is returned to the caller (the app starts the chart); the app only calls
    // `begin` when `hold` is true, so a legacy start leaves the hold idle.
    assert!(matches!(state.apply_command(command), Some(LinkCommand::StartChart { .. })));
    assert!(!state.start_hold.is_holding());
    assert_eq!(state.start_hold.at_ready_gate(Instant::now()), ReadyGate::Proceed);
}

#[test]
fn f4_cancel_drops_the_hold_and_a_later_release_does_nothing() {
    let now = Instant::now();
    let mut hold = held(now);
    hold.cancel();
    assert!(!hold.is_holding());
    assert_eq!(hold.at_ready_gate(now), ReadyGate::Proceed);
    assert!(!hold.release(2000));
    assert_eq!(hold.lead_us(), None);
}

#[test]
fn f4_finish_after_normal_play_leaves_no_hold() {
    let now = Instant::now();
    let mut hold = held(now);
    hold.finish();
    assert!(!hold.is_holding());
    assert_eq!(hold.at_ready_gate(now), ReadyGate::Proceed);
}

#[test]
fn f4_hello_advertises_start_hold_so_the_host_may_hold_starts() {
    assert!(matches!(
        hello_event(),
        LinkEvent::Hello { caps, .. } if caps.iter().any(|c| c == "start_hold")
    ));
}
