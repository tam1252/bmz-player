//! D2 (docs/battle.md 13.4, tool side): the peer's `tick`s are forwarded to the own BMZ as
//! `opponent_gauge`. A value-only change goes out at most once per 100 ms; a changed gauge type
//! goes out at once; the last held-back value is flushed by `poll` at its due time even when no
//! further tick arrives; `opponent_begin` (a new peer play) resets the throttle.
//! Pure `Session` API with injected `now` (no sleeping).

use bms_battle::config::Config;
use bms_battle::session::{Input, Output, SeedFn, Session, SessionParams, UiCommand};
use bms_battle_proto::{
    ChartInfo, LayoutNote, LinkCommand, LinkEvent, PeerMessage, PlayStart, RelayRequest,
    RelayResponse, Tick, layout_hash,
};
use std::time::{Duration, Instant};

const ROOM: &str = "ROOM02";

fn chart() -> ChartInfo {
    ChartInfo {
        sha256: "cd".repeat(32),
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

fn tick(play_id: u64, time_us: i64, gauge: f32, gauge_type: Option<&str>) -> Tick {
    Tick {
        play_id,
        time_us,
        ex: 0,
        combo: 0,
        max_combo: 0,
        past_notes: 0,
        gauge,
        keys: 0,
        gauge_type: gauge_type.map(str::to_string),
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
    // No countdown: the round starts at the peer's Ready.
    let params = SessionParams {
        go_delay_ms: 0,
        abort_settle: Duration::from_secs(5),
        version: "test".to_string(),
    };
    let config = Config {
        name: "host".to_string(),
        relay_url: "ws://relay.invalid/room".to_string(),
        ..Config::default()
    };
    Session::new(config, params, rng)
}

/// Host in a room with the peer, round 1 playing (own play 1 started, peer's play `peer_play`
/// has not started yet). Legacy start: the peer sends no capabilities.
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
    session.handle(now, Input::Ui(UiCommand::CreateRoom { capacity: None }));
    session.handle(now, Input::RelayOpened);
    session.handle(
        now,
        Input::Relay(RelayResponse::Created { room: ROOM.to_string(), capacity: None, you: None }),
    );
    session.handle(now, Input::Relay(RelayResponse::PeerJoined { name: "guest".to_string() }));
    session.handle(now, Input::Link(LinkEvent::Select { chart: Some(chart()) }));
    let outputs = session.handle(now, Input::Ui(UiCommand::Propose { ready: false }));
    let query = outputs
        .iter()
        .find_map(|o| match o {
            Output::Link(LinkCommand::QueryChart { request_id, .. }) => Some(*request_id),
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
    session.handle(now, peer(PeerMessage::Ready { round: 1, ready: true }));
    let outputs = session.poll(now);
    let request = outputs
        .iter()
        .find_map(|o| match o {
            Output::Link(LinkCommand::StartChart { request_id, .. }) => Some(*request_id),
            _ => None,
        })
        .expect("start_chart");
    session.handle(
        now,
        Input::Link(LinkEvent::StartResult { request_id: request, ok: true, error: None }),
    );
    session.handle(now, Input::Link(LinkEvent::PlayStart(start(1))));
}

/// The `opponent_gauge` commands among `outputs`, as (time_us, gauge, gauge_type).
fn forwarded(outputs: &[Output]) -> Vec<(i64, f32, Option<String>)> {
    outputs
        .iter()
        .filter_map(|o| match o {
            Output::Link(LinkCommand::OpponentGauge { time_us, gauge, gauge_type }) => {
                Some((*time_us, *gauge, gauge_type.clone()))
            }
            _ => None,
        })
        .collect()
}

fn peer_tick(session: &mut Session, now: Instant, play_id: u64, t: Tick) -> Vec<Output> {
    assert_eq!(t.play_id, play_id);
    session.handle(now, peer(PeerMessage::Tick { round: 1, tick: t }))
}

#[test]
fn d2_value_only_changes_are_spaced_100_ms_and_the_last_one_is_flushed_when_due() {
    let t0 = Instant::now();
    let mut session = new_session();
    reach_playing(&mut session, t0);
    // Peer play 7 starts: opponent_begin, the throttle starts empty.
    session.handle(t0, peer(PeerMessage::PlayStart { round: 1, start: start(7) }));

    // A: the first sample is forwarded at once.
    let out = peer_tick(&mut session, t0, 7, tick(7, 1_000_000, 50.0, Some("Normal")));
    assert_eq!(forwarded(&out), vec![(1_000_000, 50.0, Some("Normal".to_string()))]);

    // B and C: value-only changes within 100 ms are held back.
    let t10 = t0 + Duration::from_millis(10);
    let out = peer_tick(&mut session, t10, 7, tick(7, 1_010_000, 51.0, Some("Normal")));
    assert!(forwarded(&out).is_empty(), "held back inside 100 ms: {out:?}");
    let t20 = t0 + Duration::from_millis(20);
    let out = peer_tick(&mut session, t20, 7, tick(7, 1_020_000, 52.0, Some("Normal")));
    assert!(forwarded(&out).is_empty(), "held back inside 100 ms: {out:?}");

    // No further tick arrives: the flush is due at last send + 100 ms, and `poll` sends the
    // newest held-back value (C), not B.
    let due = t0 + Duration::from_millis(100);
    assert_eq!(session.next_deadline(), Some(due), "next deadline is last send + 100 ms");
    let out = session.poll(t0 + Duration::from_millis(99));
    assert!(forwarded(&out).is_empty(), "not due at 99 ms");
    let out = session.poll(due);
    assert_eq!(forwarded(&out), vec![(1_020_000, 52.0, Some("Normal".to_string()))]);
    // Nothing is pending any more.
    assert!(forwarded(&session.poll(due + Duration::from_secs(1))).is_empty());
    assert_eq!(session.next_deadline(), None, "no pending gauge after the flush");
}

#[test]
fn d2_a_held_back_value_is_also_flushed_by_a_later_tick_at_the_due_time() {
    let t0 = Instant::now();
    let mut session = new_session();
    reach_playing(&mut session, t0);
    session.handle(t0, peer(PeerMessage::PlayStart { round: 1, start: start(7) }));
    peer_tick(&mut session, t0, 7, tick(7, 0, 10.0, Some("Normal")));

    let t30 = t0 + Duration::from_millis(30);
    assert!(
        forwarded(&peer_tick(&mut session, t30, 7, tick(7, 30_000, 11.0, Some("Normal"))))
            .is_empty()
    );
    // A tick at 120 ms is itself past the spacing: it is forwarded (the newest value wins).
    let t120 = t0 + Duration::from_millis(120);
    let out = peer_tick(&mut session, t120, 7, tick(7, 120_000, 12.0, Some("Normal")));
    assert_eq!(forwarded(&out), vec![(120_000, 12.0, Some("Normal".to_string()))]);
    assert_eq!(session.next_deadline(), None, "the 30 ms value was superseded, nothing pending");
}

#[test]
fn d2_a_changed_gauge_type_is_forwarded_at_once_inside_the_spacing() {
    let t0 = Instant::now();
    let mut session = new_session();
    reach_playing(&mut session, t0);
    session.handle(t0, peer(PeerMessage::PlayStart { round: 1, start: start(7) }));
    peer_tick(&mut session, t0, 7, tick(7, 0, 50.0, Some("Normal")));

    // 20 ms later the gauge type changes (GAS shift): no waiting.
    let t20 = t0 + Duration::from_millis(20);
    let out = peer_tick(&mut session, t20, 7, tick(7, 20_000, 3.0, Some("Hard")));
    assert_eq!(forwarded(&out), vec![(20_000, 3.0, Some("Hard".to_string()))]);

    // A value-only change right after that is held back again (spacing counts from the send).
    let t30 = t0 + Duration::from_millis(30);
    assert!(
        forwarded(&peer_tick(&mut session, t30, 7, tick(7, 30_000, 4.0, Some("Hard")))).is_empty()
    );
    assert_eq!(session.next_deadline(), Some(t20 + Duration::from_millis(100)));
}

#[test]
fn d2_a_type_change_to_none_also_counts_as_a_change() {
    let t0 = Instant::now();
    let mut session = new_session();
    reach_playing(&mut session, t0);
    session.handle(t0, peer(PeerMessage::PlayStart { round: 1, start: start(7) }));
    peer_tick(&mut session, t0, 7, tick(7, 0, 50.0, Some("Normal")));
    let t5 = t0 + Duration::from_millis(5);
    let out = peer_tick(&mut session, t5, 7, tick(7, 5_000, 49.0, None));
    assert_eq!(forwarded(&out), vec![(5_000, 49.0, None)]);
}

#[test]
fn d2_new_opponent_begin_resets_the_throttle_and_drops_the_held_value() {
    let t0 = Instant::now();
    let mut session = new_session();
    reach_playing(&mut session, t0);
    session.handle(t0, peer(PeerMessage::PlayStart { round: 1, start: start(7) }));
    peer_tick(&mut session, t0, 7, tick(7, 0, 50.0, Some("Normal")));
    let t10 = t0 + Duration::from_millis(10);
    assert!(
        forwarded(&peer_tick(&mut session, t10, 7, tick(7, 10_000, 51.0, Some("Normal"))))
            .is_empty()
    );
    assert!(session.next_deadline().is_some(), "play 7 holds a value");

    // The peer starts play 8 (quick retry): opponent_begin resets the throttle and the held
    // value of play 7 is gone.
    let t20 = t0 + Duration::from_millis(20);
    let out = session.handle(t20, peer(PeerMessage::PlayStart { round: 1, start: start(8) }));
    assert!(
        out.iter().any(|o| matches!(o, Output::Link(LinkCommand::OpponentBegin { .. }))),
        "opponent_begin is sent for the new play"
    );
    assert_eq!(session.next_deadline(), None, "the held value of play 7 is dropped");
    assert!(forwarded(&session.poll(t0 + Duration::from_millis(200))).is_empty());

    // The first tick of play 8 goes out at once, even though play 7 sent 20 ms ago.
    let t25 = t0 + Duration::from_millis(25);
    let out = peer_tick(&mut session, t25, 8, tick(8, 2_000, 40.0, Some("Normal")));
    assert_eq!(forwarded(&out), vec![(2_000, 40.0, Some("Normal".to_string()))]);
}

#[test]
fn d2_every_forwarded_command_is_an_opponent_gauge_for_the_own_link() {
    // Sanity: the forwarded commands are the only opponent-related link output here, and the
    // relay carries nothing extra for a plain tick stream (no `opponent_gauge` to the peer).
    let t0 = Instant::now();
    let mut session = new_session();
    reach_playing(&mut session, t0);
    session.handle(t0, peer(PeerMessage::PlayStart { round: 1, start: start(7) }));
    let out = peer_tick(&mut session, t0, 7, tick(7, 0, 50.0, Some("Normal")));
    assert!(out.iter().all(|o| !matches!(o, Output::Relay(RelayRequest::Relay { data, .. })
        if data.get("type") == Some(&serde_json::json!("opponent_gauge")))));
}
