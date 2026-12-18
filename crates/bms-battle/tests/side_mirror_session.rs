//! M7-M9 (bms-battle, side mirror, docs/battle.md 17.4-17.7): the pure `Session` API with an
//! injected clock, like `cross_player_session.rs`. Covers which `arm` (mirror / opponent) a
//! round sends, the `same_layout` comparison with one side mirrored, and the peer `player`
//! message (its absence counts as 1P with an unknown arrangement).

use bms_battle::config::Config;
use bms_battle::session::{Input, Output, SeedFn, Session, SessionParams, UiCommand};
use bms_battle_proto::{
    ChartInfo, LayoutNote, LinkEvent, PROTOCOL, PeerMessage, PlayStart, RelayResponse, lane_hash,
    layout_hash,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const ROOM: &str = "ROOM17";

/// Caps of an own BMZ that can mirror (docs/battle.md 17.5, 17.3).
const CAPS_MIRROR: &[&str] =
    &["query_chart", "start_chart", "arm_seed", "opponent", "options", "arm_mirror"];
/// Caps of a BMZ from before `arm_mirror`.
const CAPS_OLD: &[&str] = &["query_chart", "start_chart", "arm_seed", "opponent", "options"];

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

/// The own player's `hello`, with an engine (`bmz`), so that a room with `bmz` peers is the
/// same-engine room that sends `arm`.
fn own_hello(caps: &[&str]) -> Input {
    Input::Link(LinkEvent::Hello {
        protocol: PROTOCOL,
        app: "bmz-player".to_string(),
        version: "test".to_string(),
        caps: caps.iter().map(|c| (*c).to_string()).collect(),
        player_name: None,
        engine: Some("bmz".to_string()),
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

fn ui(session: &Session, now: Instant) -> Value {
    serde_json::to_value(session.ui_state(now)).expect("ui state json")
}

/// Host creates the room, the guest joins with a `bmz` hello (`player` is sent only when given).
fn host_room(
    session: &mut Session,
    now: Instant,
    own: Input,
    peer_player: Option<PeerMessage>,
) -> Vec<Output> {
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
            caps: Vec::new(),
            engine: Some("bmz".to_string()),
            app: Some("bmz-player".to_string()),
        }),
    ));
    if let Some(player) = peer_player {
        out.extend(session.handle(now, peer(player)));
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
/// outputs of the whole start, which hold `arm` (same-engine room) and `go`.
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

/// The `arm` of a round, as JSON.
fn arm_of(outputs: &[Output]) -> Value {
    first_link(outputs, "arm").expect("an arm in a same-engine room")
}

/// `mirror` of an `arm`; the field is absent when false.
fn arm_mirror(arm: &Value) -> bool {
    arm.get("mirror").and_then(Value::as_bool).unwrap_or(false)
}

// ---------------------------------------------------------------------------------------------
// M7: which `arm` a round sends (docs/battle.md 17.5).
// ---------------------------------------------------------------------------------------------

/// One row: room arrange, the own side, the own `options` arrange, the peer side and arrange,
/// and the expected `arm.mirror` and `arm.opponent` (`None` = absent).
struct Case {
    name: &'static str,
    room: Option<&'static str>,
    own_side: &'static str,
    own_options: Option<&'static str>,
    peer_side: &'static str,
    peer_arrange: Option<&'static str>,
    mirror: bool,
    opponent: Option<(&'static str, bool)>,
}

#[test]
fn side_mirror_m7_arm_mirror_and_opponent_follow_the_side_and_the_arrangement() {
    let cases = [
        Case {
            name: "room random, own 2P, peer 1P: own mirrors, peer does not",
            room: Some("random"),
            own_side: "2p",
            own_options: None,
            peer_side: "1p",
            peer_arrange: Some("random"),
            mirror: true,
            opponent: Some(("random", false)),
        },
        Case {
            name: "room s-random, both 2P: both mirror",
            room: Some("s-random"),
            own_side: "2p",
            own_options: None,
            peer_side: "2p",
            peer_arrange: Some("s-random"),
            mirror: true,
            opponent: Some(("s-random", true)),
        },
        Case {
            name: "room random, own 1P, peer 2P: only the peer mirrors",
            room: Some("random"),
            own_side: "1p",
            own_options: None,
            peer_side: "2p",
            peer_arrange: Some("random"),
            mirror: false,
            opponent: Some(("random", true)),
        },
        Case {
            name: "room off, own 2P: OFF is never mirrored",
            room: Some("off"),
            own_side: "2p",
            own_options: None,
            peer_side: "2p",
            peer_arrange: Some("off"),
            mirror: false,
            opponent: Some(("off", false)),
        },
        Case {
            name: "each own, own MIRROR and peer S-RANDOM: MIRROR stays, S-RANDOM of 1P is not mirrored",
            room: None,
            own_side: "2p",
            own_options: Some("mirror"),
            peer_side: "1p",
            peer_arrange: Some("s-random"),
            mirror: false,
            opponent: Some(("s-random", false)),
        },
        Case {
            name: "each own, own RANDOM on 2P, peer arrangement unknown: no opponent",
            room: None,
            own_side: "2p",
            own_options: Some("random"),
            peer_side: "1p",
            peer_arrange: None,
            mirror: true,
            opponent: None,
        },
        Case {
            name: "each own, own arrangement unknown on 2P: no mirror",
            room: None,
            own_side: "2p",
            own_options: None,
            peer_side: "2p",
            peer_arrange: Some("random"),
            mirror: false,
            opponent: Some(("random", true)),
        },
    ];
    for case in cases {
        let t0 = Instant::now();
        let mut session = new_session(case.own_side);
        let mut all = host_room(
            &mut session,
            t0,
            own_hello(CAPS_MIRROR),
            Some(PeerMessage::Player {
                side: case.peer_side.to_string(),
                arrange: case.peer_arrange.map(str::to_string),
            }),
        );
        set_arrange(&mut session, t0, case.room);
        if let Some(options) = case.own_options {
            all.extend(
                session
                    .handle(t0, Input::Link(LinkEvent::Options { arrange: options.to_string() })),
            );
        }
        all.extend(start_round(&mut session, t0));
        let arm = arm_of(&all);
        assert_eq!(arm_mirror(&arm), case.mirror, "{}: arm {arm}", case.name);
        match case.opponent {
            Some((arrange, mirror)) => assert_eq!(
                arm["opponent"],
                json!({ "arrange": arrange, "mirror": mirror }),
                "{}: arm {arm}",
                case.name
            ),
            None => assert!(arm.get("opponent").is_none(), "{}: arm {arm}", case.name),
        }
    }
}

#[test]
fn side_mirror_m7_bmz_without_arm_mirror_gets_no_mirror_fields_and_is_flagged_on_2p() {
    let t0 = Instant::now();
    let mut session = new_session("2p");
    let mut all = host_room(
        &mut session,
        t0,
        own_hello(CAPS_OLD),
        Some(PeerMessage::Player { side: "1p".to_string(), arrange: Some("random".to_string()) }),
    );
    set_arrange(&mut session, t0, Some("random"));
    all.extend(start_round(&mut session, t0));
    let arm = arm_of(&all);
    assert!(arm.get("mirror").is_none(), "no mirror for a BMZ without arm_mirror: {arm}");
    assert!(arm.get("opponent").is_none(), "no opponent for a BMZ without arm_mirror: {arm}");
    assert_eq!(ui(&session, t0)["room"]["side_unsupported"], true);
}

#[test]
fn side_mirror_m7_bmz_with_arm_mirror_on_1p_is_not_flagged() {
    let t0 = Instant::now();
    let mut session = new_session("1p");
    host_room(&mut session, t0, own_hello(CAPS_OLD), None);
    assert_eq!(ui(&session, t0)["room"]["side_unsupported"], false);
}

// ---------------------------------------------------------------------------------------------
// M8: `same_layout` with one side mirrored (docs/battle.md 17.7).
// ---------------------------------------------------------------------------------------------

/// The notes of a play: lanes 1, 2, 1, 3 in time order (keys of a 7K chart).
fn notes() -> Vec<LayoutNote> {
    vec![
        LayoutNote { id: 0, time_us: 1_000_000, lane: 1, kind: 0, end_time_us: 0 },
        LayoutNote { id: 1, time_us: 1_100_000, lane: 2, kind: 0, end_time_us: 0 },
        LayoutNote { id: 2, time_us: 2_000_000, lane: 1, kind: 0, end_time_us: 0 },
        LayoutNote { id: 3, time_us: 2_500_000, lane: 3, kind: 0, end_time_us: 0 },
    ]
}

/// The notes as a 2P player's BMZ places them: keys reflected, scratch stays.
fn reflected(notes: &[LayoutNote]) -> Vec<LayoutNote> {
    notes
        .iter()
        .map(|note| {
            let lane = if (1..=7).contains(&note.lane) { 8 - note.lane } else { note.lane };
            LayoutNote { lane, ..*note }
        })
        .collect()
}

fn start(play_id: u64, notes: Vec<LayoutNote>, mirror: bool) -> PlayStart {
    PlayStart {
        play_id,
        chart: chart(),
        total_notes: notes.len() as u32,
        arrange: "random".to_string(),
        arrange_2p: "off".to_string(),
        double_option: "off".to_string(),
        seed: 0,
        armed: true,
        ln_policy: "ln".to_string(),
        rule_mode: "normal".to_string(),
        gauge: "Normal".to_string(),
        end_time_us: 3_000_000,
        lane_count: 8,
        scratch_lanes: vec![0],
        layout_hash: layout_hash(&notes),
        lane_hash: Some(lane_hash(&notes)),
        time_offset_us: None,
        mirror,
        lr2_seed: None,
        notes,
    }
}

/// Plays a round where the own and the peer `play_start` are given, and returns the round UI.
fn same_layout_after(own: PlayStart, peer_start: PlayStart) -> Value {
    let t0 = Instant::now();
    let mut session = new_session("2p");
    host_room(&mut session, t0, own_hello(CAPS_MIRROR), None);
    start_round(&mut session, t0);
    session.handle(t0, Input::Link(LinkEvent::PlayStart(own)));
    session.handle(t0, peer(PeerMessage::PlayStart { round: 1, start: peer_start }));
    ui(&session, t0)["room"]["round"].clone()
}

#[test]
fn side_mirror_m8_own_mirror_against_a_plain_peer_is_the_same_layout() {
    let own = start(1, reflected(&notes()), true);
    let peer_start = start(2, notes(), false);
    let round = same_layout_after(own, peer_start);
    assert_eq!(round["same_layout"], true, "{round}");
    assert_eq!(round["same_layout_mirrored"], true, "{round}");
}

#[test]
fn side_mirror_m8_both_mirrored_is_the_same_layout_as_before() {
    let own = start(1, reflected(&notes()), true);
    let peer_start = start(2, reflected(&notes()), true);
    let round = same_layout_after(own, peer_start);
    assert_eq!(round["same_layout"], true, "{round}");
    assert_eq!(round["same_layout_mirrored"], false, "{round}");
}

#[test]
fn side_mirror_m8_neither_mirrored_is_the_same_layout_as_before() {
    let own = start(1, notes(), false);
    let peer_start = start(2, notes(), false);
    let round = same_layout_after(own, peer_start);
    assert_eq!(round["same_layout"], true, "{round}");
    assert_eq!(round["same_layout_mirrored"], false, "{round}");
}

#[test]
fn side_mirror_m8_a_wrong_mirror_claim_is_a_different_layout() {
    // The own play says it is mirrored, but its notes are the plain ones.
    let own = start(1, notes(), true);
    let peer_start = start(2, notes(), false);
    let round = same_layout_after(own, peer_start);
    assert_eq!(round["same_layout"], false, "{round}");
    assert_eq!(round["same_layout_mirrored"], true, "{round}");
}

// ---------------------------------------------------------------------------------------------
// M9: the peer's `player` (docs/battle.md 17.4).
// ---------------------------------------------------------------------------------------------

#[test]
fn side_mirror_m9_peer_without_player_counts_as_1p_with_unknown_arrangement() {
    let t0 = Instant::now();
    let mut session = new_session("2p");
    let mut all = host_room(&mut session, t0, own_hello(CAPS_MIRROR), None);
    set_arrange(&mut session, t0, None);
    all.extend(start_round(&mut session, t0));
    let arm = arm_of(&all);
    assert!(arm.get("opponent").is_none(), "unknown peer arrangement: no opponent: {arm}");
    let state = ui(&session, t0);
    assert_eq!(state["room"]["peer"]["side"], "1p", "{state}");
    assert_eq!(state["room"]["peer"]["arrange"], Value::Null, "{state}");
    assert_eq!(state["room"]["me"]["side"], "2p", "{state}");
}

#[test]
fn side_mirror_m9_peer_player_shows_the_side_and_arrangement_in_state() {
    let t0 = Instant::now();
    let mut session = new_session("1p");
    host_room(
        &mut session,
        t0,
        own_hello(CAPS_MIRROR),
        Some(PeerMessage::Player { side: "2p".to_string(), arrange: Some("S-Random".to_string()) }),
    );
    let state = ui(&session, t0);
    assert_eq!(state["room"]["peer"]["side"], "2p", "{state}");
    assert_eq!(state["room"]["peer"]["arrange"], "s-random", "{state}");
    assert_eq!(state["room"]["me"]["side"], "1p", "{state}");
}
