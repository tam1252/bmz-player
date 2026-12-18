//! docs/battle.md 19.3, 19.4: ready that is set by itself, through the pure `Session` API.

use bms_battle::config::Config;
use bms_battle::session::{Input, Output, SeedFn, Session, SessionParams, UiCommand};
use bms_battle_proto::{
    ChartInfo, LinkCommand, LinkEvent, PeerMessage, RelayRequest, RelayResponse,
};
use serde_json::Value;
use std::time::{Duration, Instant};

const ROOM: &str = "ROOM19";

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

fn new_session() -> Session {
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
        name: "me".to_string(),
        relay_url: "ws://relay.invalid/room".to_string(),
        ..Config::default()
    };
    Session::new(config, params, rng)
}

fn hello() -> Input {
    Input::Link(LinkEvent::Hello {
        protocol: bms_battle_proto::PROTOCOL,
        app: "bmz-player".to_string(),
        version: "test".to_string(),
        caps: Vec::new(),
        player_name: None,
        engine: None,
    })
}

fn scene(name: &str) -> Input {
    Input::Link(LinkEvent::Scene { scene: name.to_string() })
}

/// The `type` of every relayed peer message among `outputs`.
fn sent(outputs: &[Output]) -> Vec<String> {
    outputs
        .iter()
        .filter_map(|o| match o {
            Output::Relay(RelayRequest::Relay { data, .. }) => {
                data.get("type").and_then(Value::as_str).map(str::to_string)
            }
            _ => None,
        })
        .collect()
}

fn ready_me(session: &Session, now: Instant) -> bool {
    let state = serde_json::to_value(session.ui_state(now)).expect("json");
    state["room"]["round"]["ready"]["me"].as_bool().expect("ready.me")
}

/// Answers the player's `query_chart` found in `outputs` ("the chart is there").
fn answer_query(session: &mut Session, now: Instant, outputs: &[Output]) {
    let id = outputs.iter().find_map(|o| match o {
        Output::Link(LinkCommand::QueryChart { request_id, .. }) => Some(*request_id),
        _ => None,
    });
    if let Some(request_id) = id {
        session.handle(
            now,
            Input::Link(LinkEvent::ChartStatus {
                request_id,
                sha256: chart().sha256,
                available: true,
            }),
        );
    }
}

/// A guest in a room whose host proposed round 1; both have the chart (the `confirm` phase).
fn guest_in_confirm(now: Instant) -> Session {
    let mut guest = new_session();
    guest.handle(now, Input::LinkConnected);
    guest.handle(now, hello());
    guest.handle(now, Input::Ui(UiCommand::JoinRoom { code: ROOM.to_string() }));
    guest.handle(now, Input::RelayOpened);
    guest.handle(
        now,
        Input::Relay(RelayResponse::Joined {
            room: ROOM.to_string(),
            peer_name: "host".to_string(),
            capacity: None,
            you: None,
            members: Vec::new(),
        }),
    );
    let outputs = guest.handle(now, peer(PeerMessage::Propose { round: 1, chart: chart() }));
    answer_query(&mut guest, now, &outputs);
    guest.handle(now, peer(PeerMessage::Have { round: 1, available: true }));
    guest
}

#[test]
fn q3_guest_is_not_made_ready_by_itself_on_any_screen() {
    let t0 = Instant::now();
    let mut guest = guest_in_confirm(t0);
    for name in ["result", "select", "decide", "select"] {
        let outputs = guest.handle(t0, scene(name));
        assert!(!sent(&outputs).contains(&"ready".to_string()), "no ready on {name}: {outputs:?}");
        assert!(!ready_me(&guest, t0), "not ready on {name}");
    }
    // Ready is pressed by hand (19.4).
    let outputs = guest.handle(t0, Input::Ui(UiCommand::Ready { ready: true }));
    assert!(sent(&outputs).contains(&"ready".to_string()), "ready by hand: {outputs:?}");
    assert!(ready_me(&guest, t0));
}

#[test]
fn q7_no_automatic_ready_when_auto_flow_is_off() {
    let t0 = Instant::now();
    let mut guest = guest_in_confirm(t0);
    assert!(!ready_me(&guest, t0), "no scene yet");
    guest.handle(
        t0,
        Input::Ui(UiCommand::SetConfig {
            name: None,
            relay_url: None,
            note_speed: None,
            tunnel: None,
            public_url: None,
            prewarm: None,
            side: None,
            public_relay: None,
            reports: None,
            capacity: None,
            auto_flow: Some(false),
        }),
    );
    guest.handle(t0, scene("select"));
    assert!(!ready_me(&guest, t0));
}

#[test]
fn q1_propose_with_ready_gets_the_proposer_ready_in_confirm() {
    let t0 = Instant::now();
    let mut host = new_session();
    host.handle(t0, Input::LinkConnected);
    host.handle(t0, hello());
    host.handle(t0, Input::Ui(UiCommand::CreateRoom { capacity: None }));
    host.handle(t0, Input::RelayOpened);
    host.handle(
        t0,
        Input::Relay(RelayResponse::Created { room: ROOM.to_string(), capacity: None, you: None }),
    );
    host.handle(t0, Input::Relay(RelayResponse::PeerJoined { name: "guest".to_string() }));
    host.handle(t0, Input::Link(LinkEvent::Select { chart: Some(chart()) }));
    let outputs = host.handle(t0, Input::Ui(UiCommand::Propose { ready: true }));
    answer_query(&mut host, t0, &outputs);
    assert!(!ready_me(&host, t0), "not before confirm");
    let outputs = host.handle(t0, peer(PeerMessage::Have { round: 1, available: true }));
    assert!(sent(&outputs).contains(&"ready".to_string()), "ready sent: {outputs:?}");
    assert!(ready_me(&host, t0));
}
