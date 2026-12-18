//! J3-J7 and J6b (docs/battle.md 16.5, bms-battle side): the rooms of two different engines, through
//! the pure `Session` API with injected `now` (no sleeping, no real relay). The peer's messages are
//! scripted. Every test drives a whole round where it matters, so that the commands are the ones
//! a real round sends. Per-test notes are in the test names.

use bms_battle::config::Config;
use bms_battle::session::{Input, Output, SeedFn, Session, SessionParams, UiCommand};
use bms_battle_proto::{
    ChartInfo, JudgeEvent, LayoutNote, LinkEvent, PROTOCOL, PeerMessage, PlayResult, PlayStart,
    RelayResponse, Tick, lane_hash, layout_hash,
};
use serde_json::Value;
use std::time::{Duration, Instant};

const ROOM: &str = "ROOM16";

fn chart() -> ChartInfo {
    ChartInfo {
        sha256: "ab".repeat(32),
        md5: "cd".repeat(16),
        title: "Song".to_string(),
        key_mode: "7k".to_string(),
        ..ChartInfo::default()
    }
}

fn other_chart() -> ChartInfo {
    ChartInfo { sha256: "ef".repeat(32), ..chart() }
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

fn peer(message: PeerMessage) -> Input {
    Input::Relay(RelayResponse::Peer {
        data: serde_json::to_value(message).expect("json"),
        from: None,
    })
}

/// The own player's `hello` (the link message of the player, section 3.2).
fn own_hello(app: &str, engine: Option<&str>, caps: &[&str]) -> Input {
    Input::Link(LinkEvent::Hello {
        protocol: PROTOCOL,
        app: app.to_string(),
        version: "test".to_string(),
        caps: caps.iter().map(|c| (*c).to_string()).collect(),
        player_name: None,
        engine: engine.map(str::to_string),
    })
}

/// The link commands among `outputs`, as JSON (so that the tests read the wire names).
fn link_json(outputs: &[Output]) -> Vec<Value> {
    outputs
        .iter()
        .filter_map(|o| match o {
            Output::Link(command) => Some(serde_json::to_value(command).expect("json")),
            _ => None,
        })
        .collect()
}

fn link_types(outputs: &[Output]) -> Vec<String> {
    link_json(outputs).iter().map(|v| v["type"].as_str().unwrap_or("").to_string()).collect()
}

fn first_link(outputs: &[Output], ty: &str) -> Option<Value> {
    link_json(outputs).into_iter().find(|v| v["type"] == ty)
}

/// Every relayed peer message among `outputs`.
fn relay_data(outputs: &[Output]) -> Vec<Value> {
    outputs
        .iter()
        .filter_map(|o| match o {
            Output::Relay(bms_battle_proto::RelayRequest::Relay { data, .. }) => Some(data.clone()),
            _ => None,
        })
        .collect()
}

fn ui(session: &Session, now: Instant) -> Value {
    serde_json::to_value(session.ui_state(now)).expect("ui state json")
}

/// Host creates a room and a guest (`peer_engine` / `peer_app`, `None` = absent in its `hello`)
/// joins it. `own` is the own player's `hello`, or `None` to connect without it.
fn host_room(
    session: &mut Session,
    now: Instant,
    own: Option<Input>,
    peer_engine: Option<&str>,
    peer_app: Option<&str>,
) -> Vec<Output> {
    let mut out = session.handle(now, Input::LinkConnected);
    if let Some(own) = own {
        out.extend(session.handle(now, own));
    }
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
            engine: peer_engine.map(str::to_string),
            app: peer_app.map(str::to_string),
        }),
    ));
    out.extend(session.handle(now, Input::Link(LinkEvent::Select { chart: Some(chart()) })));
    out
}

/// Propose, answer the own availability (when the player is asked), both ready. Returns the
/// outputs; the last one holds `go` (the host's `go` is sent when both are ready).
fn agree(session: &mut Session, now: Instant) -> Vec<Output> {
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
    out
}

/// `agree`, then the countdown ends (go delay 0): the own player is asked to start the chart
/// (when it can), and the start is accepted.
fn start_round(session: &mut Session, now: Instant) -> Vec<Output> {
    let mut out = agree(session, now);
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

fn tap(id: u32, time_us: i64, lane: u8) -> LayoutNote {
    LayoutNote { id, time_us, lane, kind: 0, end_time_us: 0 }
}

/// The own notes: lanes 1, 2, 1, 3 in time order.
fn own_notes() -> Vec<LayoutNote> {
    vec![tap(0, 1_000_000, 1), tap(1, 1_100_000, 2), tap(2, 2_000_000, 1), tap(3, 2_500_000, 3)]
}

/// The peer's notes: the same lanes in the same order, other ids, and times rounded a little
/// differently (the times do not enter `lane_hash`).
fn peer_notes() -> Vec<LayoutNote> {
    vec![tap(10, 1_000_007, 1), tap(20, 1_100_007, 2), tap(11, 2_000_007, 1), tap(30, 2_500_007, 3)]
}

fn start_of(play_id: u64, notes: Vec<LayoutNote>, rule_mode: &str) -> PlayStart {
    PlayStart {
        play_id,
        chart: chart(),
        total_notes: notes.len() as u32,
        arrange: "off".to_string(),
        arrange_2p: "off".to_string(),
        double_option: "off".to_string(),
        seed: 0,
        armed: false,
        ln_policy: "ln".to_string(),
        rule_mode: rule_mode.to_string(),
        gauge: "Normal".to_string(),
        end_time_us: 3_000_000,
        lane_count: 8,
        scratch_lanes: vec![0],
        layout_hash: layout_hash(&notes),
        lane_hash: Some(lane_hash(&notes)),
        time_offset_us: None,
        mirror: false,
        lr2_seed: None,
        notes,
    }
}

fn judge(seq: u64, time_us: i64, lane: u8, code: u8, note_id: Option<u32>) -> JudgeEvent {
    JudgeEvent {
        seq,
        time_us,
        lane,
        judge: code,
        side: 0,
        delta_us: 0,
        advances: note_id.is_some(),
        note_id,
    }
}

fn own_play_start(session: &mut Session, now: Instant, start: PlayStart) -> Vec<Output> {
    session.handle(now, Input::Link(LinkEvent::PlayStart(start)))
}

fn peer_play_start(session: &mut Session, now: Instant, start: PlayStart) -> Vec<Output> {
    session.handle(now, peer(PeerMessage::PlayStart { round: 1, start }))
}

fn own_judges(
    session: &mut Session,
    now: Instant,
    play_id: u64,
    events: Vec<JudgeEvent>,
) -> Vec<Output> {
    session.handle(now, Input::Link(LinkEvent::Judges { play_id, events }))
}

fn peer_judges(
    session: &mut Session,
    now: Instant,
    play_id: u64,
    events: Vec<JudgeEvent>,
) -> Vec<Output> {
    session.handle(now, peer(PeerMessage::Judges { round: 1, play_id, events }))
}

fn result_of(play_id: u64) -> PlayResult {
    PlayResult {
        play_id,
        ex: 0,
        max_combo: 0,
        bp: 0,
        counts: [0; 6],
        clear: 5,
        gauge: 60.0,
        score_rate: 50.0,
    }
}

/// Both players finish: the own result and the peer's result (the round is over afterwards).
fn finish_both(session: &mut Session, now: Instant, own_id: u64, peer_id: u64) -> Vec<Output> {
    let mut out = session.handle(
        now,
        Input::Link(LinkEvent::PlayEnd { play_id: own_id, reason: "finished".to_string() }),
    );
    out.extend(session.handle(now, Input::Link(LinkEvent::Result(result_of(own_id)))));
    out.extend(
        session.handle(now, peer(PeerMessage::Result { round: 1, result: result_of(peer_id) })),
    );
    out
}

fn tick(play_id: u64, time_us: i64, gauge: f32) -> Tick {
    Tick {
        play_id,
        time_us,
        ex: 0,
        combo: 0,
        max_combo: 0,
        past_notes: 0,
        gauge,
        keys: 0,
        gauge_type: None,
    }
}

/// The `events` of the first `opponent_events` among `outputs` (as JSON arrays).
fn opponent_events(outputs: &[Output]) -> Vec<Value> {
    first_link(outputs, "opponent_events")
        .map(|v| v["events"].as_array().cloned().unwrap_or_default())
        .unwrap_or_default()
}

/// The `note_id` of each event (`null` as `None`).
fn note_ids(events: &[Value]) -> Vec<Option<u64>> {
    events.iter().map(|e| e[7].as_u64()).collect()
}

/// Mixed room (own `openlr2` / `lr2` with every capability, peer `bmz`), after the countdown.
fn mixed_room_playing(now: Instant) -> Session {
    let mut session = new_session();
    host_room(
        &mut session,
        now,
        Some(own_hello(
            "openlr2",
            Some("lr2"),
            &["query_chart", "start_chart", "arm_seed", "opponent"],
        )),
        Some("bmz"),
        Some("bmz-player"),
    );
    start_round(&mut session, now);
    session
}

/// Same-engine room (own and peer `bmz`, the old `hello` without `engine`), after the countdown.
fn same_room_playing(now: Instant) -> Session {
    let mut session = new_session();
    host_room(
        &mut session,
        now,
        Some(own_hello("bmz-player", None, &[])),
        None,
        Some("bmz-player"),
    );
    start_round(&mut session, now);
    session
}

// ---------------------------------------------------------------------------------------------
// J3: capabilities decide the commands
// ---------------------------------------------------------------------------------------------

#[test]
fn j3_player_without_caps_and_not_bmz_gets_no_optional_command_in_a_whole_round() {
    let t0 = Instant::now();
    let mut session = new_session();
    let mut all = host_room(
        &mut session,
        t0,
        Some(own_hello("openlr2", Some("lr2"), &[])),
        Some("bmz"),
        Some("bmz-player"),
    );
    all.extend(start_round(&mut session, t0));
    all.extend(own_play_start(&mut session, t0, start_of(1, own_notes(), "Lr2")));
    all.extend(peer_play_start(&mut session, t0, start_of(1, peer_notes(), "Lr2")));
    all.extend(own_judges(&mut session, t0, 1, vec![judge(1, 1_000_000, 1, 0, Some(0))]));
    all.extend(peer_judges(&mut session, t0, 1, vec![judge(1, 1_000_007, 1, 0, Some(10))]));
    all.extend(finish_both(&mut session, t0, 1, 1));

    // Only `hello` is left: no query_chart, start_chart, arm / disarm, opponent_*, release.
    assert_eq!(link_types(&all), vec!["hello".to_string()], "{:?}", link_json(&all));
    // The play itself still goes on: the round finished.
    assert_eq!(ui(&session, t0)["room"]["round"]["phase"], "finished");
}

#[test]
fn j3_old_bmz_player_hello_without_engine_or_caps_gets_the_legacy_commands() {
    let t0 = Instant::now();
    let mut session = new_session();
    let mut all = host_room(
        &mut session,
        t0,
        Some(own_hello("bmz-player", None, &[])),
        None,
        Some("bmz-player"),
    );
    all.extend(start_round(&mut session, t0));
    all.extend(own_play_start(&mut session, t0, start_of(1, own_notes(), "Lr2")));
    all.extend(peer_play_start(&mut session, t0, start_of(1, peer_notes(), "Lr2")));
    all.extend(own_judges(&mut session, t0, 1, vec![judge(1, 1_000_000, 1, 0, Some(0))]));
    all.extend(peer_judges(&mut session, t0, 1, vec![judge(1, 1_000_007, 1, 0, Some(10))]));
    all.extend(finish_both(&mut session, t0, 1, 1));

    let types = link_types(&all);
    for wanted in [
        "query_chart",
        "start_chart",
        "arm",
        "opponent_begin",
        "opponent_judges",
        "opponent_events",
        "opponent_result",
        "opponent_end",
    ] {
        assert!(types.iter().any(|t| t == wanted), "{wanted} is sent: {types:?}");
    }
}

#[test]
fn j3_declared_caps_are_honoured_in_a_same_engine_room() {
    let t0 = Instant::now();
    let mut session = new_session();
    let mut all = host_room(
        &mut session,
        t0,
        Some(own_hello(
            "openlr2",
            Some("lr2"),
            &["query_chart", "start_chart", "arm_seed", "opponent"],
        )),
        Some("lr2"),
        Some("openlr2"),
    );
    all.extend(start_round(&mut session, t0));
    all.extend(own_play_start(&mut session, t0, start_of(1, own_notes(), "Lr2")));
    all.extend(peer_play_start(&mut session, t0, start_of(1, peer_notes(), "Lr2")));
    let types = link_types(&all);
    for wanted in ["query_chart", "start_chart", "arm", "opponent_begin"] {
        assert!(types.iter().any(|t| t == wanted), "{wanted} is sent: {types:?}");
    }
}

#[test]
fn j3_nothing_is_sent_to_a_player_before_its_hello() {
    // 16.3: until the player's `hello` arrives it has no capabilities. The query waits for the
    // hello, then goes out at once.
    let t0 = Instant::now();
    let mut session = new_session();
    host_room(&mut session, t0, None, Some("bmz"), Some("bmz-player"));
    let out = session.handle(t0, Input::Ui(UiCommand::Propose { ready: false }));
    assert!(link_types(&out).is_empty(), "no command before the hello: {:?}", link_json(&out));

    let out = session.handle(t0, own_hello("openlr2", Some("lr2"), &["query_chart"]));
    assert!(link_types(&out).contains(&"query_chart".to_string()), "{:?}", link_json(&out));
}

// ---------------------------------------------------------------------------------------------
// J4: a player without start_chart starts the play by hand
// ---------------------------------------------------------------------------------------------

#[test]
fn j4_start_chart_missing_sets_manual_start_and_no_start_chart_is_sent() {
    let t0 = Instant::now();
    let mut session = new_session();
    host_room(
        &mut session,
        t0,
        Some(own_hello("openlr2", Some("lr2"), &["query_chart", "opponent", "arm_seed"])),
        Some("lr2"),
        Some("openlr2"),
    );
    agree(&mut session, t0);
    let out = session.poll(t0);
    assert!(first_link(&out, "start_chart").is_none(), "no start_chart: {:?}", link_json(&out));
    assert_eq!(ui(&session, t0)["room"]["round"]["manual_start"], true);
    assert_eq!(ui(&session, t0)["room"]["round"]["me"]["playing"], false);
}

#[test]
fn j4_matching_play_start_begins_the_play_and_another_chart_does_not() {
    let t0 = Instant::now();
    let mut session = new_session();
    host_room(
        &mut session,
        t0,
        Some(own_hello("openlr2", Some("lr2"), &["query_chart", "opponent", "arm_seed"])),
        Some("lr2"),
        Some("openlr2"),
    );
    agree(&mut session, t0);
    session.poll(t0);

    // A play of another chart is not the round's play (it is treated like any other play).
    let mut other = start_of(1, own_notes(), "Lr2");
    other.chart = other_chart();
    own_play_start(&mut session, t0, other);
    assert_eq!(ui(&session, t0)["room"]["round"]["me"]["playing"], false);

    // The proposed chart: the play is recognised.
    own_play_start(&mut session, t0, start_of(2, own_notes(), "Lr2"));
    assert_eq!(ui(&session, t0)["room"]["round"]["me"]["playing"], true);
}

// ---------------------------------------------------------------------------------------------
// J5: arm is not sent in a mixed room; same_layout is decided by lane_hash there
// ---------------------------------------------------------------------------------------------

#[test]
fn j5_mixed_room_sends_no_arm_and_same_engine_room_does() {
    let t0 = Instant::now();

    let mut mixed = new_session();
    let mut all = host_room(
        &mut mixed,
        t0,
        Some(own_hello(
            "openlr2",
            Some("lr2"),
            &["query_chart", "start_chart", "arm_seed", "opponent"],
        )),
        Some("bmz"),
        Some("bmz-player"),
    );
    all.extend(start_round(&mut mixed, t0));
    assert!(
        !link_types(&all).contains(&"arm".to_string()),
        "no arm in a mixed room: {:?}",
        link_json(&all)
    );
    assert!(
        relay_data(&all).iter().any(|d| d["type"] == "go" && d["seed"].is_u64()),
        "go carries the seed"
    );

    let mut same = new_session();
    let mut all = host_room(
        &mut same,
        t0,
        Some(own_hello("bmz-player", None, &[])),
        None,
        Some("bmz-player"),
    );
    all.extend(start_round(&mut same, t0));
    assert!(link_types(&all).contains(&"arm".to_string()), "arm in a same-engine room");
}

#[test]
fn j5_mixed_room_same_layout_is_decided_by_lane_hash() {
    let t0 = Instant::now();
    // Lanes equal, times different (layout_hash differs): same in a mixed room.
    let mut session = mixed_room_playing(t0);
    own_play_start(&mut session, t0, start_of(1, own_notes(), "Lr2"));
    peer_play_start(&mut session, t0, start_of(1, peer_notes(), "Lr2"));
    assert_eq!(ui(&session, t0)["room"]["round"]["same_layout"], true);

    // Lanes differ: not the same.
    let mut session = mixed_room_playing(t0);
    let mut other_lanes = peer_notes();
    other_lanes[3].lane = 4;
    own_play_start(&mut session, t0, start_of(1, own_notes(), "Lr2"));
    peer_play_start(&mut session, t0, start_of(1, other_lanes, "Lr2"));
    assert_eq!(ui(&session, t0)["room"]["round"]["same_layout"], false);

    // The peer's play_start has no lane_hash: unknown.
    let mut session = mixed_room_playing(t0);
    let mut no_hash = start_of(1, peer_notes(), "Lr2");
    no_hash.lane_hash = None;
    own_play_start(&mut session, t0, start_of(1, own_notes(), "Lr2"));
    peer_play_start(&mut session, t0, no_hash);
    assert!(ui(&session, t0)["room"]["round"]["same_layout"].is_null());
}

#[test]
fn j5_same_engine_room_same_layout_is_decided_by_layout_hash() {
    let t0 = Instant::now();
    // layout_hash equal, lane_hash absent: same.
    let mut session = same_room_playing(t0);
    let mut own = start_of(1, own_notes(), "Lr2");
    own.lane_hash = None;
    let mut peer_same = start_of(1, own_notes(), "Lr2");
    peer_same.lane_hash = None;
    own_play_start(&mut session, t0, own);
    peer_play_start(&mut session, t0, peer_same);
    assert_eq!(ui(&session, t0)["room"]["round"]["same_layout"], true);

    // lane_hash equal but times differ (layout_hash differs): not the same in a same-engine room.
    let mut session = same_room_playing(t0);
    own_play_start(&mut session, t0, start_of(1, own_notes(), "Lr2"));
    peer_play_start(&mut session, t0, start_of(1, peer_notes(), "Lr2"));
    assert_eq!(ui(&session, t0)["room"]["round"]["same_layout"], false);
}

// ---------------------------------------------------------------------------------------------
// J6: note ids are replaced in a mixed room
// ---------------------------------------------------------------------------------------------

#[test]
fn j6_mixed_room_replaces_note_ids_by_lane_and_order() {
    let t0 = Instant::now();
    let mut session = mixed_room_playing(t0);
    own_play_start(&mut session, t0, start_of(1, own_notes(), "Lr2"));
    peer_play_start(&mut session, t0, start_of(1, peer_notes(), "Lr2"));
    // Peer 11 is the 2nd note of lane 1 -> own 2 (the 2nd of lane 1 in own time order).
    // Peer 20 is the only note of lane 2 -> own 1. Peer 999 is not in the peer's notes; the
    // empty POOR has no note at all.
    let out = peer_judges(
        &mut session,
        t0,
        1,
        vec![
            judge(1, 2_000_007, 1, 0, Some(11)),
            judge(2, 1_100_007, 2, 1, Some(20)),
            judge(3, 2_200_000, 1, 4, Some(999)),
            judge(4, 2_300_000, 1, 5, None),
        ],
    );
    assert_eq!(note_ids(&opponent_events(&out)), vec![Some(2), Some(1), None, None]);
}

#[test]
fn j6_mixed_room_with_different_lanes_gives_null_note_ids() {
    let t0 = Instant::now();
    let mut session = mixed_room_playing(t0);
    let mut other_lanes = peer_notes();
    other_lanes[3].lane = 4;
    own_play_start(&mut session, t0, start_of(1, own_notes(), "Lr2"));
    peer_play_start(&mut session, t0, start_of(1, other_lanes, "Lr2"));
    let out = peer_judges(
        &mut session,
        t0,
        1,
        vec![judge(1, 2_000_007, 1, 0, Some(11)), judge(2, 1_100_007, 2, 1, Some(20))],
    );
    assert_eq!(note_ids(&opponent_events(&out)), vec![None, None]);
}

#[test]
fn j6_mixed_room_without_own_play_start_gives_null_note_ids() {
    let t0 = Instant::now();
    let mut session = mixed_room_playing(t0);
    peer_play_start(&mut session, t0, start_of(1, peer_notes(), "Lr2"));
    let out = peer_judges(
        &mut session,
        t0,
        1,
        vec![judge(1, 2_000_007, 1, 0, Some(11)), judge(2, 1_100_007, 2, 1, Some(20))],
    );
    assert_eq!(note_ids(&opponent_events(&out)), vec![None, None]);
}

#[test]
fn j6_same_engine_room_keeps_the_note_ids() {
    let t0 = Instant::now();
    let mut session = same_room_playing(t0);
    own_play_start(&mut session, t0, start_of(1, own_notes(), "Lr2"));
    peer_play_start(&mut session, t0, start_of(1, peer_notes(), "Lr2"));
    let out = peer_judges(
        &mut session,
        t0,
        1,
        vec![judge(1, 2_000_007, 1, 0, Some(11)), judge(2, 1_100_007, 2, 1, Some(20))],
    );
    assert_eq!(note_ids(&opponent_events(&out)), vec![Some(11), Some(20)]);
}

// ---------------------------------------------------------------------------------------------
// J6b (bms-battle side): times are moved to the own player's time base in a mixed room
// ---------------------------------------------------------------------------------------------

#[test]
fn j6b_mixed_room_moves_peer_times_by_the_time_offsets() {
    let t0 = Instant::now();
    let mut session = mixed_room_playing(t0);
    let mut own = start_of(1, own_notes(), "Lr2");
    own.time_offset_us = Some(500_000);
    let mut theirs = start_of(1, peer_notes(), "Lr2");
    theirs.time_offset_us = Some(1_000_000);
    own_play_start(&mut session, t0, own);
    peer_play_start(&mut session, t0, theirs);

    // peer time - peer offset + own offset = 3_000_000 - 1_000_000 + 500_000
    let out = peer_judges(&mut session, t0, 1, vec![judge(1, 3_000_000, 1, 0, Some(11))]);
    let events = opponent_events(&out);
    assert_eq!(events[0][1], 2_500_000, "opponent_events time_us: {events:?}");

    let out =
        session.handle(t0, peer(PeerMessage::Tick { round: 1, tick: tick(1, 3_000_000, 50.0) }));
    let gauge = first_link(&out, "opponent_gauge").expect("opponent_gauge is sent");
    assert_eq!(gauge["time_us"], 2_500_000, "opponent_gauge time_us: {gauge}");
}

#[test]
fn j6b_before_the_own_play_start_the_own_offset_counts_as_zero() {
    let t0 = Instant::now();
    let mut session = mixed_room_playing(t0);
    let mut theirs = start_of(1, peer_notes(), "Lr2");
    theirs.time_offset_us = Some(1_000_000);
    peer_play_start(&mut session, t0, theirs);
    let out = peer_judges(&mut session, t0, 1, vec![judge(1, 3_000_000, 1, 0, Some(11))]);
    assert_eq!(opponent_events(&out)[0][1], 2_000_000);
}

#[test]
fn j6b_same_engine_room_does_not_move_the_times() {
    let t0 = Instant::now();
    let mut session = same_room_playing(t0);
    let mut own = start_of(1, own_notes(), "Lr2");
    own.time_offset_us = Some(500_000);
    let mut theirs = start_of(1, peer_notes(), "Lr2");
    theirs.time_offset_us = Some(1_000_000);
    own_play_start(&mut session, t0, own);
    peer_play_start(&mut session, t0, theirs);
    let out = peer_judges(&mut session, t0, 1, vec![judge(1, 3_000_000, 1, 0, Some(11))]);
    assert_eq!(opponent_events(&out)[0][1], 3_000_000);
    let out =
        session.handle(t0, peer(PeerMessage::Tick { round: 1, tick: tick(1, 3_000_000, 50.0) }));
    assert_eq!(first_link(&out, "opponent_gauge").expect("gauge")["time_us"], 3_000_000);
}

#[test]
fn j6b_start_offset_compares_the_times_after_removing_the_offsets() {
    let t0 = Instant::now();
    // Own tick at 6.0 s with offset 1.0 s, peer tick at 5.0 s with offset 0: same point of the
    // chart, so the start offset is 0 ms.
    let mut session = mixed_room_playing(t0);
    let mut own = start_of(1, own_notes(), "Lr2");
    own.time_offset_us = Some(1_000_000);
    own_play_start(&mut session, t0, own);
    peer_play_start(&mut session, t0, start_of(1, peer_notes(), "Lr2"));
    session.handle(t0, Input::Link(LinkEvent::Tick(tick(1, 6_000_000, 50.0))));
    session.handle(t0, peer(PeerMessage::Tick { round: 1, tick: tick(1, 5_000_000, 50.0) }));
    assert_eq!(ui(&session, t0)["room"]["round"]["start_offset_ms"], 0);

    // Same engine: the offsets are not used, so the same ticks show 1000 ms.
    let mut session = same_room_playing(t0);
    let mut own = start_of(1, own_notes(), "Lr2");
    own.time_offset_us = Some(1_000_000);
    own_play_start(&mut session, t0, own);
    peer_play_start(&mut session, t0, start_of(1, peer_notes(), "Lr2"));
    session.handle(t0, Input::Link(LinkEvent::Tick(tick(1, 6_000_000, 50.0))));
    session.handle(t0, peer(PeerMessage::Tick { round: 1, tick: tick(1, 5_000_000, 50.0) }));
    assert_eq!(ui(&session, t0)["room"]["round"]["start_offset_ms"], 1000);
}

// ---------------------------------------------------------------------------------------------
// J7: rule differences are reported, the result is not changed
// ---------------------------------------------------------------------------------------------

fn rule_notes_after(own: PlayStart, peer_start: PlayStart) -> (Vec<String>, Value) {
    let t0 = Instant::now();
    let mut session = mixed_room_playing(t0);
    own_play_start(&mut session, t0, own);
    peer_play_start(&mut session, t0, peer_start);
    let state = ui(&session, t0);
    let notes = state["room"]["round"]["rule_notes"]
        .as_array()
        .expect("rule_notes")
        .iter()
        .map(|v| v.as_str().unwrap_or("").to_string())
        .collect();
    (notes, state)
}

#[test]
fn j7_different_total_notes_are_reported() {
    let mut theirs = start_of(1, peer_notes(), "Lr2");
    theirs.total_notes = 5;
    let (notes, state) = rule_notes_after(start_of(1, own_notes(), "Lr2"), theirs);
    assert_eq!(notes, vec!["total_notes".to_string()]);
    assert_eq!(state["room"]["round"]["rule_modes"]["me"], "Lr2");
    assert_eq!(state["room"]["round"]["rule_modes"]["peer"], "Lr2");
}

#[test]
fn j7_different_rule_modes_are_reported_but_lr2_and_lr2oraja_are_the_same() {
    let (notes, state) =
        rule_notes_after(start_of(1, own_notes(), "Beatoraja"), start_of(1, peer_notes(), "Lr2"));
    assert_eq!(notes, vec!["rule_mode".to_string()]);
    assert_eq!(state["room"]["round"]["rule_modes"]["me"], "Beatoraja");
    assert_eq!(state["room"]["round"]["rule_modes"]["peer"], "Lr2");

    let (notes, _) =
        rule_notes_after(start_of(1, own_notes(), "Lr2"), start_of(1, peer_notes(), "Lr2Oraja"));
    assert!(notes.is_empty(), "Lr2 and Lr2Oraja count as the same: {notes:?}");
}

#[test]
fn j7_both_differences_are_reported_in_order_and_equal_plays_report_nothing() {
    let mut theirs = start_of(1, peer_notes(), "Beatoraja");
    theirs.total_notes = 6;
    let (notes, _) = rule_notes_after(start_of(1, own_notes(), "Lr2"), theirs);
    assert_eq!(notes, vec!["total_notes".to_string(), "rule_mode".to_string()]);

    let (notes, _) =
        rule_notes_after(start_of(1, own_notes(), "Lr2"), start_of(1, peer_notes(), "Lr2"));
    assert!(notes.is_empty());
}

#[test]
fn j7_rule_notes_are_empty_until_both_play_starts_have_arrived() {
    let t0 = Instant::now();
    let mut session = mixed_room_playing(t0);
    own_play_start(&mut session, t0, start_of(1, own_notes(), "Beatoraja"));
    assert!(ui(&session, t0)["room"]["round"]["rule_notes"].as_array().unwrap().is_empty());
}

#[test]
fn j7_the_ui_state_names_the_engines_and_the_apps() {
    let t0 = Instant::now();
    let session = mixed_room_playing(t0);
    let state = ui(&session, t0);
    assert_eq!(state["room"]["mixed_engine"], true);
    assert_eq!(state["player_app"], "openlr2");
    assert_eq!(state["room"]["peer"]["name"], "guest");

    // Same engine: not mixed.
    let session = same_room_playing(t0);
    assert_eq!(ui(&session, t0)["room"]["mixed_engine"], false);
}

#[test]
fn j7_peer_app_is_shown_cut_to_24_characters() {
    let t0 = Instant::now();
    let long = "x".repeat(40);
    let mut session = new_session();
    host_room(
        &mut session,
        t0,
        Some(own_hello("openlr2", Some("lr2"), &[])),
        Some("bmz"),
        Some(long.as_str()),
    );
    let app = ui(&session, t0)["room"]["peer"]["app"].as_str().expect("peer app").to_string();
    assert_eq!(app.chars().count(), 24);
}
