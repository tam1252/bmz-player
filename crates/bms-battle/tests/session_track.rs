//! A8 (bms-battle): quick retry (a new `play_id`) rebuilds the track; `aborted` finalizes after the
//! abort-settle time (5 s) with no new `play_start`, and does not finalize if one arrives in time.
//! Uses the pure `Session` API with injected `now` (no sleeping). docs/battle.md 6.3.

use bms_battle::config::Config;
use bms_battle::session::{Input, Output, SeedFn, Session, SessionParams, UiCommand, UiRound};
use bms_battle_proto::{
    ChartInfo, JudgeEvent, LayoutNote, LinkCommand, LinkEvent, PeerMessage, PlayResult, PlayStart,
    RelayRequest, RelayResponse, layout_hash,
};
use std::time::{Duration, Instant};

const ROOM: &str = "ROOM01";
const SETTLE: Duration = Duration::from_secs(5);

fn chart() -> ChartInfo {
    ChartInfo {
        sha256: "ab".repeat(32),
        title: "Song".to_string(),
        key_mode: "7k".to_string(),
        ..ChartInfo::default()
    }
}

fn start(play_id: u64) -> PlayStart {
    let notes = vec![LayoutNote { id: 0, time_us: 1_000, lane: 1, kind: 0, end_time_us: 0 }];
    PlayStart {
        play_id,
        chart: chart(),
        total_notes: 4,
        arrange: "off".to_string(),
        arrange_2p: "off".to_string(),
        double_option: "off".to_string(),
        seed: 1,
        armed: true,
        ln_policy: "ln".to_string(),
        rule_mode: "normal".to_string(),
        gauge: "normal".to_string(),
        end_time_us: 2_000_000,
        lane_count: 8,
        scratch_lanes: vec![0],
        layout_hash: layout_hash(&notes),
        lane_hash: None,
        time_offset_us: None,
        mirror: false,
        lr2_seed: None,
        notes,
    }
}

fn judge(seq: u64, code: u8) -> JudgeEvent {
    JudgeEvent {
        seq,
        time_us: 1_000 * seq as i64,
        lane: 1,
        judge: code,
        side: 0,
        delta_us: 0,
        advances: true,
        note_id: Some(seq as u32),
    }
}

fn peer(message: PeerMessage) -> Input {
    Input::Relay(RelayResponse::Peer {
        data: serde_json::to_value(message).expect("json"),
        from: None,
    })
}

fn new_session() -> Session {
    let mut counter = 0_u64;
    let rng: SeedFn = Box::new(move || {
        counter += 1;
        counter
    });
    let params =
        SessionParams { go_delay_ms: 0, abort_settle: SETTLE, version: "test".to_string() };
    let config = Config {
        name: "host".to_string(),
        relay_url: "ws://relay.invalid/room".to_string(),
        ..Config::default()
    };
    Session::new(config, params, rng)
}

fn find_request_id(outputs: &[Output], pick: impl Fn(&LinkCommand) -> Option<u64>) -> Option<u64> {
    outputs.iter().find_map(|o| match o {
        Output::Link(command) => pick(command),
        _ => None,
    })
}

fn round_of(session: &Session, now: Instant) -> UiRound {
    session.ui_state(now).room.expect("in a room").round
}

/// Drives a host session from the empty state to a playing round 1 (play `play_id` 1 is running).
/// Returns nothing; asserts each step produced the expected output.
fn reach_playing(session: &mut Session, now: Instant) {
    session.handle(now, Input::LinkConnected);
    // Capabilities are known from the player's hello (an older BMZ: no `engine`, no `caps`).
    session.handle(
        now,
        Input::Link(LinkEvent::Hello {
            protocol: bms_battle_proto::PROTOCOL,
            app: "bmz-player".to_string(),
            version: "test".to_string(),
            caps: Vec::new(),
            player_name: None,
            engine: None,
        }),
    );
    let outputs = session.handle(now, Input::Ui(UiCommand::CreateRoom { capacity: None }));
    assert!(outputs.iter().any(|o| matches!(o, Output::RelayConnect(_))));
    session.handle(now, Input::RelayOpened);
    session.handle(
        now,
        Input::Relay(RelayResponse::Created { room: ROOM.to_string(), capacity: None, you: None }),
    );
    session.handle(now, Input::Relay(RelayResponse::PeerJoined { name: "guest".to_string() }));
    session.handle(now, Input::Link(LinkEvent::Select { chart: Some(chart()) }));

    let outputs = session.handle(now, Input::Ui(UiCommand::Propose { ready: false }));
    let query = find_request_id(&outputs, |c| match c {
        LinkCommand::QueryChart { request_id, .. } => Some(*request_id),
        _ => None,
    })
    .expect("query_chart after propose");
    session.handle(
        now,
        Input::Link(LinkEvent::ChartStatus {
            request_id: query,
            sha256: chart().sha256,
            available: true,
        }),
    );
    session.handle(now, peer(PeerMessage::Have { round: 1, available: true }));
    session.handle(now, Input::Ui(UiCommand::Ready { ready: true }));
    let outputs = session.handle(now, peer(PeerMessage::Ready { round: 1, ready: true }));
    assert!(outputs.iter().any(|o| matches!(o, Output::Link(LinkCommand::Arm { .. }))));

    let outputs = session.poll(now);
    let start_request = find_request_id(&outputs, |c| match c {
        LinkCommand::StartChart { request_id, .. } => Some(*request_id),
        _ => None,
    })
    .expect("start_chart after the countdown");
    session.handle(
        now,
        Input::Link(LinkEvent::StartResult { request_id: start_request, ok: true, error: None }),
    );
    session.handle(now, Input::Link(LinkEvent::PlayStart(start(1))));
    assert_eq!(round_of(session, now).phase, "playing");
}

#[test]
fn new_play_id_rebuilds_the_track() {
    let t0 = Instant::now();
    let mut session = new_session();
    reach_playing(&mut session, t0);

    session.handle(
        t0,
        Input::Link(LinkEvent::Judges {
            play_id: 1,
            events: vec![judge(1, 0), judge(2, 0), judge(3, 1)],
        }),
    );
    let me = round_of(&session, t0).me;
    assert_eq!(me.past_notes, 3);
    assert_eq!(me.ex, 5);

    // Quick retry: play_start with a new play_id. The own track starts over.
    let outputs = session.handle(t0, Input::Link(LinkEvent::PlayStart(start(2))));
    let forwarded = outputs.iter().any(|o| match o {
        Output::Relay(RelayRequest::Relay { data, .. }) => {
            data.get("type") == Some(&serde_json::json!("play_start"))
                && data.get("play_id") == Some(&serde_json::json!(2))
        }
        _ => false,
    });
    assert!(forwarded, "the new play_start is forwarded to the peer");
    let me = round_of(&session, t0).me;
    assert_eq!(me.past_notes, 0, "track is rebuilt");
    assert_eq!(me.ex, 0);
    assert_eq!(me.bp, 0);
    assert!(me.playing);

    // Judges of the old play are ignored.
    session.handle(t0, Input::Link(LinkEvent::Judges { play_id: 1, events: vec![judge(4, 0)] }));
    assert_eq!(round_of(&session, t0).me.past_notes, 0);

    // Judges of the new play are counted.
    session.handle(t0, Input::Link(LinkEvent::Judges { play_id: 2, events: vec![judge(1, 2)] }));
    let me = round_of(&session, t0).me;
    assert_eq!(me.past_notes, 1);
    assert_eq!(me.ex, 0);
    assert_eq!(me.combo, 1);
    assert_eq!(me.max_combo, 1);
}

/// Common setup for the abort tests: round 1 playing, the peer's play 7 has finished with EX 0,
/// and the own play 1 has one PGREAT (EX 2) before it is aborted at `t1`.
fn aborted_setup(session: &mut Session, t0: Instant) -> Instant {
    reach_playing(session, t0);
    session.handle(t0, Input::Link(LinkEvent::Judges { play_id: 1, events: vec![judge(1, 0)] }));

    session.handle(t0, peer(PeerMessage::PlayStart { round: 1, start: start(7) }));
    session.handle(
        t0,
        peer(PeerMessage::Result {
            round: 1,
            result: PlayResult {
                play_id: 7,
                ex: 0,
                max_combo: 0,
                bp: 4,
                counts: [0, 0, 0, 0, 4, 0],
                clear: 0,
                gauge: 0.0,
                score_rate: 0.0,
            },
        }),
    );
    let t1 = t0 + Duration::from_secs(10);
    let outputs = session
        .handle(t1, Input::Link(LinkEvent::PlayEnd { play_id: 1, reason: "aborted".to_string() }));
    assert!(outputs.iter().any(|o| matches!(
        o,
        Output::Relay(RelayRequest::Relay { data, .. }) if data.get("reason") == Some(&serde_json::json!("aborted"))
    )));
    t1
}

#[test]
fn aborted_play_is_finalized_after_five_seconds() {
    let t0 = Instant::now();
    let mut session = new_session();
    let t1 = aborted_setup(&mut session, t0);

    assert_eq!(session.next_deadline(), Some(t1 + SETTLE), "settle deadline is abort + 5 s");

    session.poll(t1 + Duration::from_millis(4_999));
    let round = round_of(&session, t1 + Duration::from_millis(4_999));
    assert_eq!(round.phase, "playing", "not final before 5 s");
    assert!(!round.me.is_final);

    let outputs = session.poll(t1 + SETTLE);
    let round = round_of(&session, t1 + SETTLE);
    assert_eq!(round.phase, "finished");
    assert!(round.me.is_final);
    assert_eq!(round.me.ex, 2, "the value of the track at the time of the abort");
    assert_eq!(round.winner, Some("me"));
    assert!(outputs.iter().any(|o| matches!(o, Output::Link(LinkCommand::Disarm))));
    assert_eq!(session.next_deadline(), None);
}

#[test]
fn new_play_start_in_time_cancels_the_abort_settle() {
    let t0 = Instant::now();
    let mut session = new_session();
    let t1 = aborted_setup(&mut session, t0);

    // A new play_start 2 s after the abort: the play is alive again.
    let t2 = t1 + Duration::from_secs(2);
    session.handle(t2, Input::Link(LinkEvent::PlayStart(start(2))));
    assert_eq!(session.next_deadline(), None, "no settle is pending");

    session.poll(t1 + SETTLE);
    session.poll(t1 + Duration::from_secs(60));
    let round = round_of(&session, t1 + Duration::from_secs(60));
    assert_eq!(round.phase, "playing", "still waiting for play 2");
    assert!(!round.me.is_final);
    assert!(round.me.playing);
    assert_eq!(round.me.past_notes, 0, "play 2 has no judgements yet");

    // Play 2 finishes normally: the round is decided from the final results.
    session.handle(
        t2,
        Input::Link(LinkEvent::Result(PlayResult {
            play_id: 2,
            ex: 6,
            max_combo: 4,
            bp: 0,
            counts: [3, 0, 0, 0, 0, 0],
            clear: 5,
            gauge: 80.0,
            score_rate: 75.0,
        })),
    );
    let round = round_of(&session, t2);
    assert_eq!(round.phase, "finished");
    assert_eq!(round.winner, Some("me"));
}
