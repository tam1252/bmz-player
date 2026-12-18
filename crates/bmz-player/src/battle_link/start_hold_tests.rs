//! docs/battle.md 14.2: the held start state machine.

use super::*;

fn held(now: Instant) -> StartHold {
    let mut hold = StartHold::default();
    hold.begin(7, now);
    hold
}

#[test]
fn start_hold_blocks_ready_and_sends_start_ready_once() {
    let now = Instant::now();
    let mut hold = held(now);
    assert_eq!(hold.at_ready_gate(now), ReadyGate::Hold { send_ready: Some(7) });
    // The player presses START again, the gates pass again: never re-sent.
    for _ in 0..3 {
        assert_eq!(hold.at_ready_gate(now), ReadyGate::Hold { send_ready: None });
    }
    assert!(hold.is_holding());
    assert!(!hold.forces_ready());
    assert_eq!(hold.lead_us(), None);
}

#[test]
fn start_hold_release_start_clamps_lead_and_forces_ready() {
    for (lead_ms, expected_us) in
        [(2000, 2_000_000), (0, 500_000), (100, 500_000), (9000, 5_000_000)]
    {
        let now = Instant::now();
        let mut hold = held(now);
        assert!(hold.release(lead_ms));
        assert_eq!(hold.at_ready_gate(now), ReadyGate::Proceed);
        assert!(hold.forces_ready());
        assert_eq!(hold.lead_us(), Some(expected_us));
        hold.finish();
        assert_eq!(hold.lead_us(), None);
    }
    // A release without a hold changes nothing.
    let mut hold = StartHold::default();
    assert!(!hold.release(2000));
    assert_eq!(hold.at_ready_gate(Instant::now()), ReadyGate::Proceed);
}

#[test]
fn start_hold_timeout_and_link_loss_keep_the_skin_lead() {
    let now = Instant::now();
    let mut hold = held(now);
    assert!(!hold.expire(now + START_HOLD_TIMEOUT - Duration::from_millis(1)));
    assert_eq!(
        hold.at_ready_gate(now + Duration::from_secs(29)),
        ReadyGate::Hold { send_ready: Some(7) }
    );
    assert_eq!(hold.at_ready_gate(now + START_HOLD_TIMEOUT), ReadyGate::Proceed);
    assert_eq!(hold.lead_us(), None);
    assert!(!hold.forces_ready());

    let mut hold = held(now);
    assert!(hold.release_default());
    assert_eq!(hold.at_ready_gate(now), ReadyGate::Proceed);
    assert_eq!(hold.lead_us(), None);

    // LinkState::reset (disconnect / setting off) does the same.
    let mut state = LinkState::default();
    state.start_hold.begin(1, now);
    state.reset();
    assert!(!state.start_hold.is_holding());
    assert_eq!(state.start_hold.lead_us(), None);
}

#[test]
fn start_hold_is_only_set_by_begin_and_dropped_by_cancel() {
    let now = Instant::now();
    // No hold: normal plays, quick retry and a start_chart without `hold` never wait.
    let mut hold = StartHold::default();
    assert_eq!(hold.at_ready_gate(now), ReadyGate::Proceed);
    assert!(!hold.is_holding());
    let mut hold = held(now);
    hold.cancel();
    assert_eq!(hold.at_ready_gate(now), ReadyGate::Proceed);
    assert!(!hold.release(2000));
}

#[test]
fn start_hold_release_start_command_goes_through_link_state() {
    let now = Instant::now();
    let mut state = LinkState::default();
    state.start_hold.begin(3, now);
    assert!(state.apply_command(LinkCommand::ReleaseStart { lead_ms: 1234 }).is_none());
    assert_eq!(state.start_hold.lead_us(), Some(1_234_000));
}

#[test]
fn start_hold_hello_advertises_the_capability() {
    assert!(matches!(
        hello_event(),
        LinkEvent::Hello { caps, .. } if caps.iter().any(|cap| cap == "start_hold")
    ));
}
