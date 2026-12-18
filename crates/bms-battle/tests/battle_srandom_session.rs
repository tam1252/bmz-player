//! T6, T7, T8 (1v1) of docs/battle.md 23.8: the 2P side of an OpenLR2-Battle player (23.2) and
//! the room of the battle S-RANDOM (23.3, 23.4), through the pure `Session` API with an
//! injected clock, like `side_mirror_session.rs`. The own player and the peer's `hello` are
//! scripted, so every capability combination is reachable.

use bms_battle::config::Config;
use bms_battle::session::{Input, Output, SeedFn, Session, SessionParams, UiCommand};
use bms_battle_proto::{
    ChartInfo, LinkEvent, PROTOCOL, PeerMessage, RelayRequest, RelayResponse, lr2_seed_from_go_seed,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const ROOM: &str = "ROOM23";

/// An OpenLR2-Battle of section 23 and a BMZ: `arm_mirror` and `arm_lr2_srandom` are there.
const CAPS_NEW_OPENLR2: &[&str] =
    &["query_chart", "start_chart", "opponent", "arm_lr2", "arm_mirror", "arm_lr2_srandom"];
/// An OpenLR2-Battle of section 20: `arm_lr2` only, no `arm_mirror`, no `arm_lr2_srandom`.
const CAPS_OLD_OPENLR2: &[&str] = &["query_chart", "start_chart", "opponent", "arm_lr2"];
const CAPS_BMZ: &[&str] = &[
    "query_chart",
    "start_chart",
    "arm_seed",
    "opponent",
    "options",
    "arm_mirror",
    "arm_lr2",
    "arm_lr2_srandom",
];
/// A BMZ from before section 23: it has `arm_lr2` and `arm_mirror`, not `arm_lr2_srandom`.
const CAPS_BMZ_BEFORE_23: &[&str] =
    &["query_chart", "start_chart", "arm_seed", "opponent", "options", "arm_mirror", "arm_lr2"];

/// The caps the peer's tool says in its `hello`.
const TOOL_ALL: &[&str] = &["arm_lr2", "arm_mirror", "arm_lr2_srandom"];
const TOOL_NO_MIRROR: &[&str] = &["arm_lr2", "arm_lr2_srandom"];
const TOOL_NO_SRANDOM: &[&str] = &["arm_lr2", "arm_mirror"];

fn chart() -> ChartInfo {
    ChartInfo {
        sha256: "ab".repeat(32),
        md5: "cd".repeat(16),
        title: "Song".to_string(),
        key_mode: "7k".to_string(),
        ..ChartInfo::default()
    }
}

fn new_session(side: &str) -> Session {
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
        side: side.to_string(),
        ..Config::default()
    };
    Session::new(config, params, rng)
}

fn peer(message: PeerMessage) -> Input {
    Input::Relay(RelayResponse::Peer {
        data: serde_json::to_value(message).expect("json"),
        from: None,
    })
}

fn own_hello(app: &str, engine: &str, caps: &[&str]) -> Input {
    Input::Link(LinkEvent::Hello {
        protocol: PROTOCOL,
        app: app.to_string(),
        version: "test".to_string(),
        caps: caps.iter().map(|c| (*c).to_string()).collect(),
        player_name: None,
        engine: Some(engine.to_string()),
    })
}

fn link_json(outputs: &[Output]) -> Vec<Value> {
    outputs
        .iter()
        .filter_map(|o| match o {
            Output::Link(command) => Some(serde_json::to_value(command).expect("json")),
            _ => None,
        })
        .collect()
}

fn first_link(outputs: &[Output], ty: &str) -> Option<Value> {
    link_json(outputs).into_iter().find(|v| v["type"] == ty)
}

/// The peer messages the tool sends (`relay` requests), as JSON.
fn relay_data(outputs: &[Output]) -> Vec<Value> {
    outputs
        .iter()
        .filter_map(|o| match o {
            Output::Relay(RelayRequest::Relay { data, .. }) => Some(data.clone()),
            _ => None,
        })
        .collect()
}

fn ui(session: &Session, now: Instant) -> Value {
    serde_json::to_value(session.ui_state(now)).expect("ui state json")
}

/// The peer of a scenario.
struct Peer {
    engine: &'static str,
    app: &'static str,
    /// Caps of its tool's `hello`.
    caps: &'static [&'static str],
    /// Its `player` message (side, arrangement), sent only when given.
    player: Option<(&'static str, Option<&'static str>)>,
}

/// The host creates the room, the guest joins with a scripted `hello`.
fn host_room(session: &mut Session, now: Instant, own: Input, guest: &Peer) -> Vec<Output> {
    let mut out = session.handle(now, Input::LinkConnected);
    out.extend(session.handle(now, own));
    out.extend(session.handle(now, Input::Ui(UiCommand::CreateRoom { capacity: None })));
    out.extend(session.handle(now, Input::RelayOpened));
    out.extend(session.handle(
        now,
        Input::Relay(RelayResponse::Created { room: ROOM.to_string(), capacity: None, you: None }),
    ));
    out.extend(
        session.handle(now, Input::Relay(RelayResponse::PeerJoined { name: "guest".to_string() })),
    );
    out.extend(session.handle(
        now,
        peer(PeerMessage::Hello {
            build: None,
            session: None,
            protocol: PROTOCOL,
            version: "test".to_string(),
            name: "guest".to_string(),
            caps: guest.caps.iter().map(|c| (*c).to_string()).collect(),
            engine: Some(guest.engine.to_string()),
            app: Some(guest.app.to_string()),
        }),
    ));
    if let Some((side, arrange)) = guest.player {
        out.extend(session.handle(
            now,
            peer(PeerMessage::Player {
                side: side.to_string(),
                arrange: arrange.map(str::to_string),
            }),
        ));
    }
    out.extend(session.handle(now, Input::Link(LinkEvent::Select { chart: Some(chart()) })));
    out
}

fn set_arrange(session: &mut Session, now: Instant, arrange: Option<&str>) {
    session.handle(
        now,
        Input::Ui(UiCommand::SetSettings {
            arrange: arrange.map(str::to_string),
            pick: "alternate".to_string(),
            rounds: 3,
        }),
    );
}

/// Propose, answer the own availability, both ready, then the countdown ends. Returns the
/// outputs of the whole start, which hold `arm` and `go`.
fn start_round(session: &mut Session, now: Instant) -> Vec<Output> {
    let mut out = session.handle(now, Input::Ui(UiCommand::Propose { ready: false }));
    if let Some(request_id) = first_link(&out, "query_chart").and_then(|v| v["request_id"].as_u64())
    {
        out.extend(session.handle(
            now,
            Input::Link(LinkEvent::ChartStatus {
                request_id,
                sha256: chart().sha256,
                available: true,
            }),
        ));
    }
    out.extend(session.handle(now, peer(PeerMessage::Have { round: 1, available: true })));
    out.extend(session.handle(now, Input::Ui(UiCommand::Ready { ready: true })));
    out.extend(session.handle(now, peer(PeerMessage::Ready { round: 1, ready: true })));
    out.extend(session.poll(now));
    if let Some(request_id) = first_link(&out, "start_chart").and_then(|v| v["request_id"].as_u64())
    {
        out.extend(session.handle(
            now,
            Input::Link(LinkEvent::StartResult { request_id, ok: true, error: None }),
        ));
    }
    out
}

fn arm_of(outputs: &[Output]) -> Value {
    first_link(outputs, "arm").expect("an arm in an LR2 seed room")
}

fn arm_mirror(arm: &Value) -> bool {
    arm.get("mirror").and_then(Value::as_bool).unwrap_or(false)
}

/// What the own player of `own_caps` gets as `arm` in a room with `guest`, on `side`, with the
/// room arrangement `room`.
fn arm_after(
    side: &str,
    own_engine: &str,
    own_caps: &[&str],
    guest: &Peer,
    room: Option<&str>,
) -> (Value, Value) {
    let t0 = Instant::now();
    let mut session = new_session(side);
    let app = if own_engine == "lr2" { "openlr2" } else { "bmz-player" };
    let mut all = host_room(&mut session, t0, own_hello(app, own_engine, own_caps), guest);
    set_arrange(&mut session, t0, room);
    all.extend(start_round(&mut session, t0));
    (arm_of(&all), ui(&session, t0))
}

const BMZ_1P: Peer = Peer { engine: "bmz", app: "bmz-player", caps: TOOL_ALL, player: None };

// ---------------------------------------------------------------------------------------------
// T6: the own OpenLR2-Battle on the 2P side.
// ---------------------------------------------------------------------------------------------

#[test]
fn t6_an_openlr2_with_arm_mirror_on_2p_gets_mirror_for_random_and_s_random() {
    for room in ["random", "s-random"] {
        let (arm, state) = arm_after("2p", "lr2", CAPS_NEW_OPENLR2, &BMZ_1P, Some(room));
        assert!(arm_mirror(&arm), "{room}: {arm}");
        assert_eq!(arm["arrange"], room, "{arm}");
        assert!(arm["lr2_seed"].is_u64(), "{arm}");
        // The peer is a BMZ on its 1P side: its chart is not mirrored.
        assert_eq!(arm["opponent"], json!({ "arrange": room, "mirror": false }), "{arm}");
        assert_eq!(state["room"]["side_unsupported"], false, "{state}");
    }
}

#[test]
fn t6_off_and_mirror_are_not_mirrored_and_a_1p_openlr2_is_never_mirrored() {
    for room in ["off", "mirror"] {
        let (arm, _) = arm_after("2p", "lr2", CAPS_NEW_OPENLR2, &BMZ_1P, Some(room));
        assert!(!arm_mirror(&arm), "{room} is not mirrored on 2P: {arm}");
    }
    let (arm, _) = arm_after("1p", "lr2", CAPS_NEW_OPENLR2, &BMZ_1P, Some("random"));
    assert!(!arm_mirror(&arm), "1P is not mirrored: {arm}");
}

#[test]
fn t6_an_openlr2_without_arm_mirror_is_treated_as_1p_and_gets_no_mirror() {
    let (arm, state) = arm_after("2p", "lr2", CAPS_OLD_OPENLR2, &BMZ_1P, Some("random"));
    assert!(arm.get("mirror").is_none(), "no mirror field: {arm}");
    assert!(arm.get("opponent").is_none(), "no opponent field: {arm}");
    assert!(arm["lr2_seed"].is_u64(), "it still gets the LR2 seed: {arm}");
    // The old OpenLR2-Battle has no side to choose: nothing is said about it.
    assert_eq!(state["room"]["side_unsupported"], false, "{state}");
}

#[test]
fn t6_a_bmz_on_2p_is_mirrored_in_an_openlr2_room_as_before() {
    let openlr2 =
        Peer { engine: "lr2", app: "openlr2", caps: TOOL_NO_MIRROR, player: Some(("1p", None)) };
    let (arm, _) = arm_after("2p", "bmz", CAPS_BMZ, &openlr2, Some("random"));
    assert!(arm_mirror(&arm), "{arm}");
    // An old OpenLR2-Battle is a 1P player, whatever it says.
    assert_eq!(arm["opponent"], json!({ "arrange": "random", "mirror": false }), "{arm}");
}

// ---------------------------------------------------------------------------------------------
// T7: the peer OpenLR2-Battle on the 2P side, and the `hello` between the tools.
// ---------------------------------------------------------------------------------------------

#[test]
fn t7_a_peer_openlr2_with_arm_mirror_on_2p_makes_opponent_mirror_true() {
    let peer_2p =
        Peer { engine: "lr2", app: "openlr2", caps: TOOL_ALL, player: Some(("2p", None)) };
    for room in ["random", "s-random"] {
        let (arm, _) = arm_after("1p", "bmz", CAPS_BMZ, &peer_2p, Some(room));
        assert!(!arm_mirror(&arm), "{arm}");
        assert_eq!(arm["opponent"], json!({ "arrange": room, "mirror": true }), "{arm}");
    }
    let (arm, _) = arm_after("1p", "bmz", CAPS_BMZ, &peer_2p, Some("off"));
    assert_eq!(arm["opponent"], json!({ "arrange": "off", "mirror": false }), "{arm}");
}

#[test]
fn t7_a_peer_openlr2_without_arm_mirror_counts_as_1p_whatever_it_says() {
    let peer_2p =
        Peer { engine: "lr2", app: "openlr2", caps: TOOL_NO_MIRROR, player: Some(("2p", None)) };
    let (arm, _) = arm_after("1p", "bmz", CAPS_BMZ, &peer_2p, Some("random"));
    assert_eq!(arm["opponent"], json!({ "arrange": "random", "mirror": false }), "{arm}");
}

#[test]
fn t7_the_tool_hello_to_the_peer_carries_arm_mirror_and_arm_lr2_srandom_of_the_player() {
    let caps_of = |own_app: &str, own_engine: &str, own_caps: &[&str]| -> Vec<String> {
        let t0 = Instant::now();
        let mut session = new_session("1p");
        let out = host_room(&mut session, t0, own_hello(own_app, own_engine, own_caps), &BMZ_1P);
        let hello = relay_data(&out)
            .into_iter()
            .rfind(|data| data["type"] == "hello")
            .expect("a peer hello");
        hello["caps"]
            .as_array()
            .map(|caps| caps.iter().filter_map(|c| c.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    };
    assert_eq!(
        caps_of("openlr2", "lr2", CAPS_NEW_OPENLR2),
        ["arm_lr2", "arm_mirror", "arm_lr2_srandom"]
    );
    assert_eq!(caps_of("openlr2", "lr2", CAPS_OLD_OPENLR2), ["arm_lr2"]);
    assert_eq!(
        caps_of("bmz-player", "bmz", CAPS_BMZ),
        ["arm_lr2", "arm_mirror", "arm_lr2_srandom"]
    );
    assert_eq!(
        caps_of("bmz-player", "bmz", CAPS_BMZ_BEFORE_23),
        ["arm_lr2", "arm_mirror"],
        "no arm_lr2_srandom without the player's"
    );
}

#[test]
fn t7_the_hello_is_sent_again_when_the_player_connects_after_it() {
    let t0 = Instant::now();
    let mut session = new_session("1p");
    // The room is open before the player says hello: the first peer hello has no caps.
    session.handle(t0, Input::LinkConnected);
    session.handle(t0, Input::Ui(UiCommand::CreateRoom { capacity: None }));
    session.handle(t0, Input::RelayOpened);
    session.handle(
        t0,
        Input::Relay(RelayResponse::Created { room: ROOM.to_string(), capacity: None, you: None }),
    );
    let first =
        session.handle(t0, Input::Relay(RelayResponse::PeerJoined { name: "guest".to_string() }));
    let hello = relay_data(&first).into_iter().find(|d| d["type"] == "hello").expect("hello");
    assert!(hello.get("caps").is_none(), "{hello}");
    let again = session.handle(t0, own_hello("openlr2", "lr2", CAPS_NEW_OPENLR2));
    let hello = relay_data(&again).into_iter().find(|d| d["type"] == "hello").expect("hello");
    assert_eq!(hello["caps"], json!(["arm_lr2", "arm_mirror", "arm_lr2_srandom"]), "{hello}");
}

// ---------------------------------------------------------------------------------------------
// T8: the room of the battle S-RANDOM (1v1).
// ---------------------------------------------------------------------------------------------

fn srandom_room_flag(own_engine: &str, own_caps: &[&str], guest: &Peer) -> (Value, Value) {
    let (arm, state) = arm_after("1p", own_engine, own_caps, guest, Some("s-random"));
    (arm, state["room"].clone())
}

#[test]
fn t8_when_everybody_has_arm_lr2_srandom_the_arm_names_s_random_and_the_room_is_flagged() {
    let openlr2 = Peer { engine: "lr2", app: "openlr2", caps: TOOL_ALL, player: None };
    let (arm, room) = srandom_room_flag("bmz", CAPS_BMZ, &openlr2);
    assert_eq!(arm["arrange"], "s-random", "{arm}");
    let seed = arm["seed"].as_u64().expect("go seed");
    assert_eq!(arm["lr2_seed"], u64::from(lr2_seed_from_go_seed(seed)), "{arm}");
    assert_eq!(room["lr2_seed_room"], true, "{room}");
    assert_eq!(room["lr2_srandom_room"], true, "{room}");
    // Both directions: an OpenLR2-Battle as the own player with a BMZ peer.
    let (arm, room) = srandom_room_flag("lr2", CAPS_NEW_OPENLR2, &BMZ_1P);
    assert_eq!(arm["arrange"], "s-random", "{arm}");
    assert!(arm["lr2_seed"].is_u64(), "{arm}");
    assert_eq!(room["lr2_srandom_room"], true, "{room}");
}

#[test]
fn t8_one_player_without_arm_lr2_srandom_keeps_the_old_arm_and_the_flag_is_false() {
    // The peer's tool does not say `arm_lr2_srandom`.
    let peer_without = Peer { engine: "lr2", app: "openlr2", caps: TOOL_NO_SRANDOM, player: None };
    let (arm, room) = srandom_room_flag("bmz", CAPS_BMZ, &peer_without);
    assert_eq!(arm["arrange"], "s-random", "the arrangement is named all the same: {arm}");
    assert!(arm["lr2_seed"].is_u64(), "{arm}");
    assert_eq!(room["lr2_seed_room"], true, "{room}");
    assert_eq!(room["lr2_srandom_room"], false, "{room}");
    // The own player does not have it.
    let openlr2 = Peer { engine: "lr2", app: "openlr2", caps: TOOL_ALL, player: None };
    let (_, room) = srandom_room_flag("bmz", CAPS_BMZ_BEFORE_23, &openlr2);
    assert_eq!(room["lr2_seed_room"], true, "{room}");
    assert_eq!(room["lr2_srandom_room"], false, "{room}");
}

#[test]
fn t8_a_room_of_one_engine_is_not_an_srandom_room() {
    let bmz = Peer { engine: "bmz", app: "bmz-player", caps: TOOL_ALL, player: None };
    let (arm, room) = srandom_room_flag("bmz", CAPS_BMZ, &bmz);
    assert!(arm.get("lr2_seed").is_none(), "BMZ and BMZ keep the seed arm: {arm}");
    assert_eq!(room["lr2_seed_room"], false, "{room}");
    assert_eq!(room["lr2_srandom_room"], false, "{room}");
}

#[test]
fn t8_the_s_random_setting_stays_in_a_battle_srandom_room_and_each_own_changes_nothing() {
    let openlr2 = Peer { engine: "lr2", app: "openlr2", caps: TOOL_ALL, player: None };
    // "Each player's own" (no room arrangement): no `arrange` in the arm, so no alignment.
    let (arm, room) = arm_after("1p", "bmz", CAPS_BMZ, &openlr2, None);
    assert_eq!(arm["arrange"], Value::Null, "{arm}");
    assert_eq!(room["room"]["settings"]["arrange"], Value::Null, "{room}");
    assert!(arm["lr2_seed"].is_u64(), "{arm}");
}
