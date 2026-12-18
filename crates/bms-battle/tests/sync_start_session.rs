//! F5-F7 (docs/battle.md 14.4, tool side): the synchronized start driven through the pure
//! `Session` API with injected `now`. Host and guest are separate sessions; the peer's messages
//! are scripted (no real relay). No sleeping.

use bms_battle::config::Config;
use bms_battle::session::UiRound;
use bms_battle::session::{Input, Output, SeedFn, Session, SessionParams, UiCommand};
use bms_battle_proto::{
    ChartInfo, LinkCommand, LinkEvent, PeerMessage, RelayRequest, RelayResponse,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const ROOM: &str = "ROOM05";
const GO_DELAY_MS: u32 = 3000;

fn chart() -> ChartInfo {
    ChartInfo {
        sha256: "ab".repeat(32),
        title: "Song".to_string(),
        key_mode: "7k".to_string(),
        ..ChartInfo::default()
    }
}

fn peer(message: PeerMessage) -> Input {
    Input::Relay(RelayResponse::Peer {
        data: serde_json::to_value(message).expect("json"),
        from: None,
    })
}

fn new_session(go_delay_ms: u32, relay_url: &str) -> Session {
    let mut counter = 0_u64;
    let rng: SeedFn = Box::new(move || {
        counter += 1;
        counter
    });
    let params = SessionParams {
        go_delay_ms,
        abort_settle: Duration::from_secs(5),
        version: "test".to_string(),
    };
    let config =
        Config { name: "me".to_string(), relay_url: relay_url.to_string(), ..Config::default() };
    Session::new(config, params, rng)
}

fn link_hello(caps: &[&str]) -> Input {
    Input::Link(LinkEvent::Hello {
        protocol: bms_battle_proto::PROTOCOL,
        app: "bmz-player".to_string(),
        version: "test".to_string(),
        caps: caps.iter().map(|c| (*c).to_string()).collect(),
        player_name: None,
        engine: None,
    })
}

/// The `data` of every relay request among `outputs`.
fn relay_data(outputs: &[Output]) -> Vec<Value> {
    outputs
        .iter()
        .filter_map(|o| match o {
            Output::Relay(RelayRequest::Relay { data, .. }) => Some(data.clone()),
            _ => None,
        })
        .collect()
}

fn relay_types(outputs: &[Output]) -> Vec<String> {
    relay_data(outputs).iter().map(|d| d["type"].as_str().unwrap_or("").to_string()).collect()
}

fn link_commands(outputs: &[Output]) -> Vec<LinkCommand> {
    outputs
        .iter()
        .filter_map(|o| match o {
            Output::Link(command) => Some(command.clone()),
            _ => None,
        })
        .collect()
}

fn release_start_count(outputs: &[Output]) -> usize {
    link_commands(outputs).iter().filter(|c| matches!(c, LinkCommand::ReleaseStart { .. })).count()
}

fn start_chart_request(outputs: &[Output]) -> Option<(u64, bool)> {
    link_commands(outputs).iter().find_map(|c| match c {
        LinkCommand::StartChart { request_id, hold, .. } => Some((*request_id, *hold)),
        _ => None,
    })
}

fn round_of(session: &Session, now: Instant) -> UiRound {
    session.ui_state(now).room.expect("in a room").round
}

fn start_ready_json(session: &Session, now: Instant) -> Value {
    let state = serde_json::to_value(session.ui_state(now)).expect("ui state json");
    state["room"]["round"]["start_ready"].clone()
}

/// Host in a room with the peer (who announced `peer_caps`). `own_hold`: this host's BMZ
/// advertises `"start_hold"`.
fn host_in_room(session: &mut Session, now: Instant, own_hold: bool, peer_caps: &[&str]) {
    session.handle(now, Input::LinkConnected);
    if own_hold {
        session.handle(now, link_hello(&["start_hold"]));
    } else {
        session.handle(now, link_hello(&[]));
    }
    session.handle(now, Input::Ui(UiCommand::CreateRoom { capacity: None }));
    session.handle(now, Input::RelayOpened);
    session.handle(
        now,
        Input::Relay(RelayResponse::Created { room: ROOM.to_string(), capacity: None, you: None }),
    );
    session.handle(now, Input::Relay(RelayResponse::PeerJoined { name: "guest".to_string() }));
    session.handle(
        now,
        peer(PeerMessage::Hello {
            build: None,
            session: None,
            protocol: bms_battle_proto::PROTOCOL,
            version: "test".to_string(),
            name: "guest".to_string(),
            engine: None,
            app: None,
            caps: peer_caps.iter().map(|c| (*c).to_string()).collect(),
        }),
    );
    session.handle(now, Input::Link(LinkEvent::Select { chart: Some(chart()) }));
}

/// Host: propose, answer both sides' availability, both ready. Returns the outputs of the
/// peer's `ready`, where the countdown starts.
fn host_ready_round(session: &mut Session, now: Instant) -> Vec<Output> {
    let outputs = session.handle(now, Input::Ui(UiCommand::Propose { ready: false }));
    let query = link_commands(&outputs)
        .iter()
        .find_map(|c| match c {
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
    session.handle(now, peer(PeerMessage::Ready { round: 1, ready: true }))
}

fn start_result_ok(session: &mut Session, now: Instant, request_id: u64) {
    session.handle(now, Input::Link(LinkEvent::StartResult { request_id, ok: true, error: None }));
}

fn pong(id: u32) -> Input {
    peer(PeerMessage::Pong { id })
}

// ---------------------------------------------------------------------------------------------
// F5: both sides sync_start: release after both start_ready, host one-way delayed, guest at once
// ---------------------------------------------------------------------------------------------

#[test]
fn f5_host_releases_after_both_start_ready_and_its_own_start_one_way_later() {
    let t0 = Instant::now();
    let mut host = new_session(GO_DELAY_MS, "ws://relay.invalid/room");
    host_in_room(&mut host, t0, true, &["sync_start"]);

    let ready = host_ready_round(&mut host, t0);
    assert!(relay_types(&ready).contains(&"go".to_string()), "go is sent: {ready:?}");

    // Ping 1 at once (countdown start); RTT 80 ms for every ping, so one way is 40 ms.
    let out = host.poll(t0);
    assert_eq!(
        relay_data(&out).iter().find(|d| d["type"] == "ping").map(|d| d["id"].clone()),
        Some(json!(1)),
        "ping 1 is sent at the start of the countdown: {out:?}"
    );
    host.handle(t0 + Duration::from_millis(80), pong(1));
    host.poll(t0 + Duration::from_secs(1));
    host.handle(t0 + Duration::from_millis(1080), pong(2));
    host.poll(t0 + Duration::from_secs(2));
    host.handle(t0 + Duration::from_millis(2080), pong(3));

    // Before the countdown ends: no start yet. At the end: start_chart with hold.
    assert!(start_chart_request(&host.poll(t0 + Duration::from_millis(2900))).is_none());
    let t_start = t0 + Duration::from_secs(3);
    let (request_id, hold) =
        start_chart_request(&host.poll(t_start)).expect("start_chart at the end of the countdown");
    assert!(hold, "both sides sync_start: start_chart carries hold: true");
    start_result_ok(&mut host, t_start + Duration::from_millis(10), request_id);

    // Own BMZ is ready (waiting at the READY gate): start_ready goes to the peer. No release yet.
    let t_own = t_start + Duration::from_millis(200);
    let out = host.handle(t_own, Input::Link(LinkEvent::StartReady { request_id }));
    assert_eq!(relay_types(&out), vec!["start_ready".to_string()]);
    assert_eq!(relay_data(&out)[0]["round"], 1);
    assert!(!relay_types(&out).contains(&"release".to_string()), "peer not ready yet");
    assert_eq!(start_ready_json(&host, t_own), json!({"me": true, "peer": false}));

    // The peer's start_ready completes the pair: release goes out now, the own release_start
    // one way (40 ms) later.
    let t_peer = t_start + Duration::from_millis(300);
    let out = host.handle(t_peer, peer(PeerMessage::StartReady { round: 1 }));
    let release = relay_data(&out)
        .into_iter()
        .find(|d| d["type"] == "release")
        .expect("release is sent once both are ready");
    assert_eq!(release["round"], 1);
    assert_eq!(release["lead_ms"], 2000);
    assert_eq!(release_start_count(&out), 0, "the own release waits one way time");
    assert_eq!(start_ready_json(&host, t_peer), json!({"me": true, "peer": true}));

    assert_eq!(release_start_count(&host.poll(t_peer + Duration::from_millis(39))), 0);
    let out = host.poll(t_peer + Duration::from_millis(40));
    assert!(
        link_commands(&out).contains(&LinkCommand::ReleaseStart { lead_ms: 2000 }),
        "release_start with lead_ms 2000 after 40 ms: {out:?}"
    );
    // Once only.
    assert_eq!(release_start_count(&host.poll(t_peer + Duration::from_secs(5))), 0);
}

#[test]
fn f5_guest_answers_pings_and_releases_its_own_start_at_once() {
    let t0 = Instant::now();
    let mut guest = new_session(GO_DELAY_MS, "ws://relay.invalid/room");
    guest.handle(t0, Input::LinkConnected);
    guest.handle(t0, link_hello(&["start_hold"]));
    guest.handle(t0, Input::Ui(UiCommand::JoinRoom { code: ROOM.to_string() }));
    guest.handle(t0, Input::RelayOpened);
    guest.handle(
        t0,
        Input::Relay(RelayResponse::Joined {
            room: ROOM.to_string(),
            peer_name: "host".to_string(),
            capacity: None,
            you: None,
            members: Vec::new(),
        }),
    );
    guest.handle(
        t0,
        peer(PeerMessage::Hello {
            build: None,
            session: None,
            protocol: bms_battle_proto::PROTOCOL,
            version: "test".to_string(),
            name: "host".to_string(),
            engine: None,
            app: None,
            caps: vec!["sync_start".to_string()],
        }),
    );
    guest.handle(t0, Input::Link(LinkEvent::Select { chart: Some(chart()) }));

    // The host proposes; the guest checks its own BMZ, the host answers its Have and Ready.
    let outputs = guest.handle(t0, peer(PeerMessage::Propose { round: 1, chart: chart() }));
    let query = link_commands(&outputs)
        .iter()
        .find_map(|c| match c {
            LinkCommand::QueryChart { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .expect("query_chart on propose");
    guest.handle(
        t0,
        Input::Link(LinkEvent::ChartStatus {
            request_id: query,
            sha256: chart().sha256,
            available: true,
        }),
    );
    guest.handle(t0, peer(PeerMessage::Have { round: 1, available: true }));
    guest.handle(t0, Input::Ui(UiCommand::Ready { ready: true }));
    guest.handle(
        t0,
        peer(PeerMessage::Go {
            round: 1,
            seed: 5,
            bms_random_seed: 6,
            delay_ms: GO_DELAY_MS,
            players: None,
        }),
    );

    let t_start = t0 + Duration::from_secs(3);
    let (request_id, hold) =
        start_chart_request(&guest.poll(t_start)).expect("guest starts at the countdown end");
    assert!(hold, "guest sends start_chart with hold when both sides sync_start");
    start_result_ok(&mut guest, t_start, request_id);

    // Pings from the host are answered at once.
    let out = guest.handle(t_start + Duration::from_millis(50), peer(PeerMessage::Ping { id: 4 }));
    assert_eq!(relay_data(&out), vec![json!({"type": "pong", "id": 4})]);

    // Own BMZ ready: start_ready goes to the host.
    let out = guest.handle(
        t_start + Duration::from_millis(100),
        Input::Link(LinkEvent::StartReady { request_id }),
    );
    assert_eq!(relay_types(&out), vec!["start_ready".to_string()]);

    // The host's release: the guest's release_start goes out immediately, with lead 2000 ms.
    let t_rel = t_start + Duration::from_millis(500);
    let out = guest.handle(t_rel, peer(PeerMessage::Release { round: 1, lead_ms: 2000 }));
    assert!(
        link_commands(&out).contains(&LinkCommand::ReleaseStart { lead_ms: 2000 }),
        "guest releases at once: {out:?}"
    );
    // A second release changes nothing.
    let out = guest.handle(t_rel, peer(PeerMessage::Release { round: 1, lead_ms: 2000 }));
    assert_eq!(release_start_count(&out), 0);
}

// ---------------------------------------------------------------------------------------------
// F6: a 20 s timeout and immediate release on peer leave / failed start
// ---------------------------------------------------------------------------------------------

/// Host, countdown of 0 ms (start_chart at the first poll), no pings answered (one way 0).
fn host_playing_held(now: Instant) -> (Session, u64) {
    let mut host = new_session(0, "ws://relay.invalid/room");
    host_in_room(&mut host, now, true, &["sync_start"]);
    host_ready_round(&mut host, now);
    let (request_id, hold) = start_chart_request(&host.poll(now)).expect("start_chart at once");
    assert!(hold);
    start_result_ok(&mut host, now, request_id);
    (host, request_id)
}

#[test]
fn f6_when_one_side_never_gets_ready_the_host_releases_at_20_seconds() {
    let t0 = Instant::now();
    let (mut host, request_id) = host_playing_held(t0);
    // Only the own BMZ is ready; the peer never says start_ready.
    host.handle(t0 + Duration::from_millis(10), Input::Link(LinkEvent::StartReady { request_id }));

    assert_eq!(host.next_deadline(), Some(t0 + Duration::from_secs(20)));
    let out = host.poll(t0 + Duration::from_millis(19_999));
    assert!(!relay_types(&out).contains(&"release".to_string()), "not before 20 s");
    assert_eq!(release_start_count(&out), 0, "not before 20 s");

    let out = host.poll(t0 + Duration::from_secs(20));
    assert!(
        relay_data(&out).iter().any(|d| d["type"] == "release" && d["lead_ms"] == 2000),
        "release at 20 s: {out:?}"
    );
    assert!(link_commands(&out).contains(&LinkCommand::ReleaseStart { lead_ms: 2000 }));
}

#[test]
fn f6_peer_leaving_releases_the_own_start_at_once() {
    let t0 = Instant::now();
    let (mut host, request_id) = host_playing_held(t0);
    host.handle(t0 + Duration::from_millis(10), Input::Link(LinkEvent::StartReady { request_id }));

    let t1 = t0 + Duration::from_secs(1);
    let out = host.handle(t1, Input::Relay(RelayResponse::PeerLeft));
    assert!(
        link_commands(&out).contains(&LinkCommand::ReleaseStart { lead_ms: 2000 }),
        "peer left: release_start at once: {out:?}"
    );
    assert!(!relay_types(&out).contains(&"release".to_string()), "nobody left to release");
}

#[test]
fn f6_failed_start_result_releases_the_own_start_at_once() {
    let t0 = Instant::now();
    let mut host = new_session(0, "ws://relay.invalid/room");
    host_in_room(&mut host, t0, true, &["sync_start"]);
    host_ready_round(&mut host, t0);
    let (request_id, _) = start_chart_request(&host.poll(t0)).expect("start_chart");

    let out = host.handle(
        t0 + Duration::from_millis(5),
        Input::Link(LinkEvent::StartResult {
            request_id,
            ok: false,
            error: Some("busy".to_string()),
        }),
    );
    assert!(
        link_commands(&out).contains(&LinkCommand::ReleaseStart { lead_ms: 2000 }),
        "failed start: release_start at once: {out:?}"
    );
    assert_eq!(round_of(&host, t0).start_error.as_deref(), Some("busy"));
}

// ---------------------------------------------------------------------------------------------
// F7: one side without sync_start: legacy start_chart, no release, round.start_ready is null
// ---------------------------------------------------------------------------------------------

#[test]
fn f7_peer_without_the_capability_gives_a_legacy_start_with_no_release() {
    let t0 = Instant::now();
    let mut host = new_session(0, "ws://relay.invalid/room");
    host_in_room(&mut host, t0, true, &[]);
    host_ready_round(&mut host, t0);

    let out = host.poll(t0);
    assert_eq!(start_chart_request(&out).map(|(_, hold)| hold), Some(false));
    let (request_id, _) = start_chart_request(&out).expect("start_chart");
    start_result_ok(&mut host, t0, request_id);
    let out = host.handle(t0, Input::Link(LinkEvent::StartReady { request_id }));
    assert!(relay_data(&out).is_empty(), "no start_ready in the legacy case: {out:?}");
    assert!(relay_types(&host.poll(t0 + Duration::from_secs(30))).is_empty());
    assert_eq!(release_start_count(&host.poll(t0 + Duration::from_secs(30))), 0);
    assert_eq!(start_ready_json(&host, t0), Value::Null, "round.start_ready is null");
}

#[test]
fn f7_own_bmz_without_the_capability_gives_a_legacy_start_even_if_the_peer_has_it() {
    let t0 = Instant::now();
    let mut host = new_session(0, "ws://relay.invalid/room");
    host_in_room(&mut host, t0, false, &["sync_start"]);
    host_ready_round(&mut host, t0);
    let out = host.poll(t0);
    assert_eq!(start_chart_request(&out).map(|(_, hold)| hold), Some(false));
    assert!(!relay_types(&out).contains(&"ping".to_string()), "no ping without sync");
    assert_eq!(start_ready_json(&host, t0), Value::Null);
}

#[test]
fn f7_guest_with_capability_but_host_without_gets_a_legacy_start() {
    let t0 = Instant::now();
    let mut guest = new_session(GO_DELAY_MS, "ws://relay.invalid/room");
    guest.handle(t0, Input::LinkConnected);
    guest.handle(t0, link_hello(&["start_hold"]));
    guest.handle(t0, Input::Ui(UiCommand::JoinRoom { code: ROOM.to_string() }));
    guest.handle(t0, Input::RelayOpened);
    guest.handle(
        t0,
        Input::Relay(RelayResponse::Joined {
            room: ROOM.to_string(),
            peer_name: "host".to_string(),
            capacity: None,
            you: None,
            members: Vec::new(),
        }),
    );
    // The host's hello carries no caps (it cannot hold starts).
    guest.handle(
        t0,
        peer(PeerMessage::Hello {
            build: None,
            session: None,
            protocol: bms_battle_proto::PROTOCOL,
            version: "test".to_string(),
            name: "host".to_string(),
            engine: None,
            app: None,
            caps: Vec::new(),
        }),
    );
    guest.handle(t0, Input::Link(LinkEvent::Select { chart: Some(chart()) }));
    let outputs = guest.handle(t0, peer(PeerMessage::Propose { round: 1, chart: chart() }));
    let query = link_commands(&outputs)
        .iter()
        .find_map(|c| match c {
            LinkCommand::QueryChart { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .expect("query_chart on propose");
    guest.handle(
        t0,
        Input::Link(LinkEvent::ChartStatus {
            request_id: query,
            sha256: chart().sha256,
            available: true,
        }),
    );
    guest.handle(t0, peer(PeerMessage::Have { round: 1, available: true }));
    guest.handle(t0, Input::Ui(UiCommand::Ready { ready: true }));
    guest.handle(
        t0,
        peer(PeerMessage::Go {
            round: 1,
            seed: 5,
            bms_random_seed: 6,
            delay_ms: GO_DELAY_MS,
            players: None,
        }),
    );
    let t_start = t0 + Duration::from_secs(3);
    let (_, hold) =
        start_chart_request(&guest.poll(t_start)).expect("guest starts at the countdown end");
    assert!(!hold, "the host lacks sync_start: start_chart without hold");
    assert_eq!(start_ready_json(&guest, t_start), Value::Null);
}

/// docs/battle.md 14.3: `round.start_ready` is `{me, peer}` (not null) from the start signal
/// (`go`, countdown) until the play begins, when both sides sync_start.
#[test]
fn f5_start_ready_is_a_pair_from_the_start_signal_on_with_sync_start() {
    let t0 = Instant::now();
    let mut host = new_session(GO_DELAY_MS, "ws://relay.invalid/room");
    host_in_room(&mut host, t0, true, &["sync_start"]);
    host_ready_round(&mut host, t0);
    assert_eq!(
        start_ready_json(&host, t0),
        json!({"me": false, "peer": false}),
        "during the countdown the pair is shown"
    );
}

// ---------------------------------------------------------------------------------------------
// S4 (docs/battle.md 21.2, 21.7): the decided time is the deadline. The core loop sleeps until
// `next_deadline`, so the own `release_start` goes out at the time the host decided (the peer's
// release plus one way), not at the next 50 ms tick. The real-time side is `release_timing.rs`.
// ---------------------------------------------------------------------------------------------

#[test]
fn s4_host_next_deadline_is_the_decided_release_time() {
    let t0 = Instant::now();
    let mut host = new_session(GO_DELAY_MS, "ws://relay.invalid/room");
    host_in_room(&mut host, t0, true, &["sync_start"]);
    host_ready_round(&mut host, t0);
    // One way 40 ms (round trip 80 ms for every ping).
    host.poll(t0);
    host.handle(t0 + Duration::from_millis(80), pong(1));
    host.poll(t0 + Duration::from_secs(1));
    host.handle(t0 + Duration::from_millis(1080), pong(2));
    host.poll(t0 + Duration::from_secs(2));
    host.handle(t0 + Duration::from_millis(2080), pong(3));
    let t_start = t0 + Duration::from_secs(3);
    let (request_id, _) =
        start_chart_request(&host.poll(t_start)).expect("start_chart at the end of the countdown");
    start_result_ok(&mut host, t_start, request_id);
    host.handle(
        t_start + Duration::from_millis(200),
        Input::Link(LinkEvent::StartReady { request_id }),
    );

    // The peer's start_ready completes the pair at an arbitrary instant, not on a 50 ms grid.
    let t_peer = t_start + Duration::from_micros(317_300);
    host.handle(t_peer, peer(PeerMessage::StartReady { round: 1 }));
    let decided = t_peer + Duration::from_millis(40);
    assert_eq!(
        host.next_deadline().filter(|at| *at <= decided),
        Some(decided),
        "the earliest deadline is the own release_start, one way after the release"
    );
    assert_eq!(release_start_count(&host.poll(decided - Duration::from_micros(1))), 0);
    assert_eq!(release_start_count(&host.poll(decided)), 1, "sent at the decided time");
}
