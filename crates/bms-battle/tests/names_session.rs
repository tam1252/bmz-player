//! H2-H4 (docs/battle.md 15.4, 15.6): the names used in a battle, through the pure `Session` API
//! with injected `now` (no sleeping, no real relay). Peer messages are scripted.

use bms_battle::config::Config;
use bms_battle::session::{Input, Output, SeedFn, Session, SessionParams, UiCommand};
use bms_battle_proto::{
    ChartInfo, LayoutNote, LinkCommand, LinkEvent, PeerMessage, PlayStart, RelayRequest,
    RelayResponse, layout_hash,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const ROOM: &str = "ROOM08";

fn chart() -> ChartInfo {
    ChartInfo {
        sha256: "ef".repeat(32),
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

fn peer(message: PeerMessage) -> Input {
    Input::Relay(RelayResponse::Peer {
        data: serde_json::to_value(message).expect("json"),
        from: None,
    })
}

/// A session whose own setting name is `name` (empty: the setting is blank).
fn new_session(name: &str) -> Session {
    let mut counter = 0_u64;
    let rng: SeedFn = Box::new(move || {
        counter += 1;
        counter
    });
    let params = SessionParams {
        go_delay_ms: 0,
        abort_settle: Duration::from_secs(5),
        version: "test".to_string(),
    };
    let config = Config {
        name: name.to_string(),
        relay_url: "ws://relay.invalid/room".to_string(),
        ..Config::default()
    };
    Session::new(config, params, rng)
}

/// docs/battle.md 15.2: the BMZ `hello`, with or without its `player_name`.
fn bmz_hello(player_name: Option<&str>) -> Input {
    Input::Link(LinkEvent::Hello {
        protocol: bms_battle_proto::PROTOCOL,
        app: "bmz-player".to_string(),
        version: "test".to_string(),
        caps: Vec::new(),
        player_name: player_name.map(str::to_string),
        engine: None,
    })
}

fn set_name(name: &str) -> Input {
    Input::Ui(UiCommand::SetConfig {
        name: Some(name.to_string()),
        relay_url: None,
        note_speed: None,
        tunnel: None,
        public_url: None,
        prewarm: None,
        side: None,
        public_relay: None,
        auto_flow: None,
        reports: None,
        capacity: None,
    })
}

/// Every relay request among `outputs`.
fn relay_requests(outputs: &[Output]) -> Vec<RelayRequest> {
    outputs
        .iter()
        .filter_map(|o| match o {
            Output::Relay(request) => Some(request.clone()),
            _ => None,
        })
        .collect()
}

/// The `data` of every relayed peer message among `outputs`.
fn relay_data(outputs: &[Output]) -> Vec<Value> {
    relay_requests(outputs)
        .into_iter()
        .filter_map(|r| match r {
            RelayRequest::Relay { data, .. } => Some(data),
            _ => None,
        })
        .collect()
}

fn opponent_begins(outputs: &[Output]) -> Vec<LinkCommand> {
    outputs
        .iter()
        .filter_map(|o| match o {
            Output::Link(command @ LinkCommand::OpponentBegin { .. }) => Some(command.clone()),
            _ => None,
        })
        .collect()
}

/// Host: create the room (the relay is open, the room code is ROOM) and let the peer join.
fn host_room_with_peer(session: &mut Session, now: Instant) {
    session.handle(now, Input::Ui(UiCommand::CreateRoom { capacity: None }));
    session.handle(now, Input::RelayOpened);
    session.handle(
        now,
        Input::Relay(RelayResponse::Created { room: ROOM.to_string(), capacity: None, you: None }),
    );
    session.handle(now, Input::Relay(RelayResponse::PeerJoined { name: "guest".to_string() }));
}

/// Host in a room with the peer, round playing (legacy start, no capabilities).
fn reach_playing(session: &mut Session, now: Instant) {
    session.handle(now, Input::LinkConnected);
    session.handle(now, bmz_hello(None));
    host_room_with_peer(session, now);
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
}

/// The peer's play starts: the own BMZ receives `opponent_begin`. Returns it.
fn peer_play_starts(session: &mut Session, now: Instant) -> LinkCommand {
    let outputs = session.handle(now, peer(PeerMessage::PlayStart { round: 1, start: start(7) }));
    let begins = opponent_begins(&outputs);
    assert_eq!(begins.len(), 1, "one opponent_begin per peer play: {outputs:?}");
    begins[0].clone()
}

fn self_name_of(command: &LinkCommand) -> Option<String> {
    match command {
        LinkCommand::OpponentBegin { self_name, .. } => self_name.clone(),
        other => panic!("not opponent_begin: {other:?}"),
    }
}

fn ui_bmz_player_name(session: &Session, now: Instant) -> Value {
    let state = serde_json::to_value(session.ui_state(now)).expect("ui state json");
    state["bmz_player_name"].clone()
}

// ---------------------------------------------------------------------------------------------
// H2: opponent_begin.self_name is the name the room was entered with
// ---------------------------------------------------------------------------------------------

#[test]
fn h2_opponent_begin_self_name_is_the_name_at_room_entry() {
    let t0 = Instant::now();
    let mut host = new_session("alice");
    reach_playing(&mut host, t0);
    let begin = peer_play_starts(&mut host, t0);
    assert_eq!(self_name_of(&begin), Some("alice".to_string()));
    assert!(
        matches!(&begin, LinkCommand::OpponentBegin { name, .. } if name == "guest"),
        "name is still the opponent's own name: {begin:?}"
    );
}

#[test]
fn h2_changing_the_setting_inside_the_room_does_not_change_self_name() {
    let t0 = Instant::now();
    let mut host = new_session("alice");
    reach_playing(&mut host, t0);
    host.handle(t0, set_name("bob"));
    assert_eq!(
        serde_json::to_value(host.ui_state(t0)).expect("json")["config"]["name"],
        "bob",
        "the setting itself did change"
    );
    let begin = peer_play_starts(&mut host, t0);
    assert_eq!(self_name_of(&begin), Some("alice".to_string()), "the room keeps its entry name");
}

#[test]
fn h2_the_hello_sent_to_the_peer_keeps_the_name_the_room_was_entered_with() {
    // docs/battle.md 15.4: the name is fixed at room entry (`Room::me_name`). The `hello` that the
    // host sends to the peer when the peer joins must carry the same name even if the setting
    // was changed while waiting for the peer.
    let t0 = Instant::now();
    let mut host = new_session("alice");
    host.handle(t0, Input::LinkConnected);
    host.handle(t0, bmz_hello(None));
    host.handle(t0, Input::Ui(UiCommand::CreateRoom { capacity: None }));
    host.handle(t0, Input::RelayOpened);
    host.handle(
        t0,
        Input::Relay(RelayResponse::Created { room: ROOM.to_string(), capacity: None, you: None }),
    );
    host.handle(t0, set_name("bob"));
    let outputs =
        host.handle(t0, Input::Relay(RelayResponse::PeerJoined { name: "guest".to_string() }));
    let hellos: Vec<Value> =
        relay_data(&outputs).into_iter().filter(|d| d["type"] == "hello").collect();
    assert_eq!(hellos.len(), 1, "one hello to the peer: {outputs:?}");
    assert_eq!(hellos[0]["name"], "alice", "hello carries the room name: {}", hellos[0]);
}

// ---------------------------------------------------------------------------------------------
// H3: the name used for create / join / hello
// ---------------------------------------------------------------------------------------------

#[test]
fn h3_create_uses_the_bmz_player_name_when_the_setting_is_empty() {
    let t0 = Instant::now();
    let mut host = new_session("");
    host.handle(t0, Input::LinkConnected);
    host.handle(t0, bmz_hello(Some("rian")));
    let outputs = host.handle(t0, Input::Ui(UiCommand::CreateRoom { capacity: None }));
    let outputs2 = host.handle(t0, Input::RelayOpened);
    let created: Vec<RelayRequest> =
        relay_requests(&outputs).into_iter().chain(relay_requests(&outputs2)).collect();
    assert!(
        created.iter().any(|r| matches!(r, RelayRequest::Create { name, .. } if name == "rian")),
        "create carries the BMZ name: {created:?}"
    );
}

#[test]
fn h3_join_uses_the_bmz_player_name_when_the_setting_is_empty() {
    let t0 = Instant::now();
    let mut guest = new_session("");
    guest.handle(t0, Input::LinkConnected);
    guest.handle(t0, bmz_hello(Some("rian")));
    let outputs = guest.handle(t0, Input::Ui(UiCommand::JoinRoom { code: ROOM.to_string() }));
    let outputs2 = guest.handle(t0, Input::RelayOpened);
    let joins: Vec<RelayRequest> =
        relay_requests(&outputs).into_iter().chain(relay_requests(&outputs2)).collect();
    assert!(
        joins.iter().any(|r| matches!(r, RelayRequest::Join { name, .. } if name == "rian")),
        "join carries the BMZ name: {joins:?}"
    );

    // The guest's hello to the host after joining carries the same name.
    let outputs = guest.handle(
        t0,
        Input::Relay(RelayResponse::Joined {
            room: ROOM.to_string(),
            peer_name: "host".to_string(),
            capacity: None,
            you: None,
            members: Vec::new(),
        }),
    );
    let hellos: Vec<Value> =
        relay_data(&outputs).into_iter().filter(|d| d["type"] == "hello").collect();
    assert_eq!(hellos.len(), 1, "one hello to the host: {outputs:?}");
    assert_eq!(hellos[0]["name"], "rian");
}

#[test]
fn h3_hello_to_the_peer_uses_the_bmz_player_name_when_the_setting_is_empty() {
    let t0 = Instant::now();
    let mut host = new_session("");
    host.handle(t0, Input::LinkConnected);
    host.handle(t0, bmz_hello(Some("rian")));
    host.handle(t0, Input::Ui(UiCommand::CreateRoom { capacity: None }));
    host.handle(t0, Input::RelayOpened);
    host.handle(
        t0,
        Input::Relay(RelayResponse::Created { room: ROOM.to_string(), capacity: None, you: None }),
    );
    let outputs =
        host.handle(t0, Input::Relay(RelayResponse::PeerJoined { name: "guest".to_string() }));
    let hellos: Vec<Value> =
        relay_data(&outputs).into_iter().filter(|d| d["type"] == "hello").collect();
    assert_eq!(hellos.len(), 1, "one hello to the peer: {outputs:?}");
    assert_eq!(hellos[0]["name"], "rian");
}

#[test]
fn h3_the_setting_wins_over_the_bmz_player_name() {
    let t0 = Instant::now();
    let mut host = new_session("alice");
    host.handle(t0, Input::LinkConnected);
    host.handle(t0, bmz_hello(Some("rian")));
    host.handle(t0, Input::Ui(UiCommand::CreateRoom { capacity: None }));
    let outputs = host.handle(t0, Input::RelayOpened);
    assert!(
        relay_requests(&outputs)
            .iter()
            .any(|r| matches!(r, RelayRequest::Create { name, .. } if name == "alice")),
        "create carries the setting: {outputs:?}"
    );
}

#[test]
fn h3_without_a_setting_or_a_bmz_name_the_name_is_player() {
    let t0 = Instant::now();
    // No hello at all.
    let mut host = new_session("");
    host.handle(t0, Input::LinkConnected);
    host.handle(t0, Input::Ui(UiCommand::CreateRoom { capacity: None }));
    let outputs = host.handle(t0, Input::RelayOpened);
    assert!(
        relay_requests(&outputs)
            .iter()
            .any(|r| matches!(r, RelayRequest::Create { name, .. } if name == "Player")),
        "no name anywhere gives Player: {outputs:?}"
    );

    // A blank BMZ name is no name.
    let mut host = new_session("");
    host.handle(t0, Input::LinkConnected);
    host.handle(t0, bmz_hello(Some("   ")));
    host.handle(t0, Input::Ui(UiCommand::CreateRoom { capacity: None }));
    let outputs = host.handle(t0, Input::RelayOpened);
    assert!(
        relay_requests(&outputs)
            .iter()
            .any(|r| matches!(r, RelayRequest::Create { name, .. } if name == "Player")),
        "a blank BMZ name gives Player: {outputs:?}"
    );
}

#[test]
fn h3_the_bmz_player_name_is_cleaned_like_the_setting() {
    let t0 = Instant::now();
    let mut host = new_session("");
    host.handle(t0, Input::LinkConnected);
    host.handle(t0, bmz_hello(Some("  rian  ")));
    host.handle(t0, Input::Ui(UiCommand::CreateRoom { capacity: None }));
    let outputs = host.handle(t0, Input::RelayOpened);
    assert!(
        relay_requests(&outputs)
            .iter()
            .any(|r| matches!(r, RelayRequest::Create { name, .. } if name == "rian")),
        "surrounding spaces are removed: {outputs:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// H4: ui state bmz_player_name
// ---------------------------------------------------------------------------------------------

#[test]
fn h4_bmz_hello_sets_bmz_player_name_in_the_state() {
    let t0 = Instant::now();
    let mut session = new_session("");
    assert_eq!(ui_bmz_player_name(&session, t0), Value::Null, "unknown before BMZ says hello");
    session.handle(t0, Input::LinkConnected);
    session.handle(t0, bmz_hello(Some("  rian  ")));
    assert_eq!(ui_bmz_player_name(&session, t0), json!("rian"), "cleaned like the setting");
}

#[test]
fn h4_a_blank_or_missing_bmz_name_is_null_in_the_state() {
    let t0 = Instant::now();
    let mut session = new_session("");
    session.handle(t0, Input::LinkConnected);
    session.handle(t0, bmz_hello(None));
    assert_eq!(ui_bmz_player_name(&session, t0), Value::Null);
    session.handle(t0, bmz_hello(Some("   ")));
    assert_eq!(ui_bmz_player_name(&session, t0), Value::Null);
}

#[test]
fn h4_a_later_hello_replaces_the_name() {
    let t0 = Instant::now();
    let mut session = new_session("");
    session.handle(t0, Input::LinkConnected);
    session.handle(t0, bmz_hello(Some("rian")));
    session.handle(t0, bmz_hello(Some("kana")));
    assert_eq!(ui_bmz_player_name(&session, t0), json!("kana"));
}

#[test]
fn h4_bmz_disconnect_clears_the_name_from_the_state() {
    let t0 = Instant::now();
    let mut session = new_session("");
    session.handle(t0, Input::LinkConnected);
    session.handle(t0, bmz_hello(Some("rian")));
    assert_eq!(ui_bmz_player_name(&session, t0), json!("rian"));
    session.handle(t0, Input::LinkDisconnected);
    assert_eq!(ui_bmz_player_name(&session, t0), Value::Null, "dropped on disconnect");
    // Reconnecting without a new hello keeps it unknown.
    session.handle(t0, Input::LinkConnected);
    assert_eq!(ui_bmz_player_name(&session, t0), Value::Null);
}
