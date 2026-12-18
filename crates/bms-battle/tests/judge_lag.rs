//! S8 (docs/battle.md 21.7): `judge_lag_ms` is computed from the own `tick` and the opponent's
//! judgements, shown in the state and put in the report. Uses the pure `Session` API with
//! injected `now` (no sleeping).

use bms_battle::config::Config;
use bms_battle::session::{
    Input, Output, ReportEvent, SeedFn, Session, SessionOptions, SessionParams, UiCommand, UiRound,
};
use bms_battle_proto::{
    ChartInfo, JudgeEvent, LayoutNote, LinkCommand, LinkEvent, PeerMessage, PlayStart,
    RelayResponse, Tick, layout_hash,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const ROOM: &str = "ROOM08";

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
        total_notes: 8,
        arrange: "off".to_string(),
        arrange_2p: "off".to_string(),
        double_option: "off".to_string(),
        seed: 1,
        armed: true,
        ln_policy: "ln".to_string(),
        rule_mode: "normal".to_string(),
        gauge: "normal".to_string(),
        end_time_us: 20_000_000,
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

fn judge_at(seq: u64, time_us: i64) -> JudgeEvent {
    JudgeEvent {
        seq,
        time_us,
        lane: 1,
        judge: 0,
        side: 0,
        delta_us: 0,
        advances: true,
        note_id: Some(seq as u32),
    }
}

fn tick(play_id: u64, time_us: i64) -> Tick {
    Tick {
        play_id,
        time_us,
        ex: 0,
        combo: 0,
        max_combo: 0,
        past_notes: 0,
        gauge: 80.0,
        keys: 0,
        gauge_type: None,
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
        name: "host".to_string(),
        relay_url: "ws://relay.invalid/room".to_string(),
        ..Config::default()
    };
    Session::new(config, params, rng)
}

fn round_of(session: &Session, now: Instant) -> UiRound {
    session.ui_state(now).room.expect("in a room").round
}

/// A host in a playing round 1 (own play 1, the peer's play 7 has started).
fn reach_playing(session: &mut Session, now: Instant) {
    session.handle(
        now,
        Input::Setup(SessionOptions {
            public_relays: vec!["ws://relay.invalid/room".to_string()],
            ..SessionOptions::default()
        }),
    );
    session.handle(now, Input::LinkConnected);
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
    let request_id = outputs
        .iter()
        .find_map(|o| match o {
            Output::Link(LinkCommand::StartChart { request_id, .. }) => Some(*request_id),
            _ => None,
        })
        .expect("start_chart after the countdown");
    session.handle(now, Input::Link(LinkEvent::StartResult { request_id, ok: true, error: None }));
    session.handle(now, Input::Link(LinkEvent::PlayStart(start(1))));
    session.handle(now, peer(PeerMessage::PlayStart { round: 1, start: start(7) }));
    assert_eq!(round_of(session, now).phase, "playing");
}

fn peer_judges(events: Vec<JudgeEvent>) -> Input {
    peer(PeerMessage::Judges { round: 1, play_id: 7, events })
}

/// The report of the running room, as the user would see it in the preview.
fn preview_body(session: &mut Session, now: Instant) -> Value {
    session
        .handle(now, Input::Ui(UiCommand::PreviewReport))
        .into_iter()
        .find_map(|o| match o {
            Output::Report(ReportEvent::Manual { data, .. }) => Some(data.body),
            _ => None,
        })
        .expect("a preview report")
}

#[test]
fn s8_judge_lag_is_the_own_time_now_minus_the_chart_time_of_the_judgements() {
    let t0 = Instant::now();
    let mut session = new_session();
    reach_playing(&mut session, t0);
    assert_eq!(round_of(&session, t0).judge_lag_ms, None, "nothing measured yet");

    // The own player's chart time was 5.000 s when its tick arrived at t0. A judgement of the
    // peer arrives 30 ms later with chart time 4.900 s: 5.000 + 0.030 - 4.900 = 130 ms.
    session.handle(t0, Input::Link(LinkEvent::Tick(tick(1, 5_000_000))));
    let t1 = t0 + Duration::from_millis(30);
    session.handle(t1, peer_judges(vec![judge_at(1, 4_900_000)]));
    let lag = round_of(&session, t1).judge_lag_ms.expect("measured");
    assert_eq!((lag.median, lag.max), (130, 130));

    // More judgements: 180 ms and 60 ms. Median of 130, 180, 60 is 130; the maximum is 180.
    session.handle(t1, peer_judges(vec![judge_at(2, 4_850_000), judge_at(3, 4_970_000)]));
    let state = serde_json::to_value(session.ui_state(t1)).expect("state json");
    assert_eq!(state["room"]["round"]["judge_lag_ms"], json!({"median": 130, "max": 180}));

    // A newer tick moves the own time on: 10.000 s at t1; a judgement at 9.800 s is 200 ms late.
    session.handle(t1, Input::Link(LinkEvent::Tick(tick(1, 10_000_000))));
    session.handle(t1, peer_judges(vec![judge_at(4, 9_800_000)]));
    let lag = round_of(&session, t1).judge_lag_ms.expect("measured");
    assert_eq!(lag.max, 200);
    assert_eq!(lag.median, 180, "median of 60, 130, 180, 200 (the upper one of two)");

    // It is in the report, too.
    let body = preview_body(&mut session, t1);
    assert_eq!(body["rounds"][0]["judge_lag_ms"], json!({"median": 180, "max": 200}), "{body}");
}

#[test]
fn s8_a_judgement_before_the_first_own_tick_is_not_measured() {
    let t0 = Instant::now();
    let mut session = new_session();
    reach_playing(&mut session, t0);
    session.handle(t0, peer_judges(vec![judge_at(1, 1_000_000)]));
    assert_eq!(round_of(&session, t0).judge_lag_ms, None);
    let body = preview_body(&mut session, t0);
    assert_eq!(body["rounds"][0]["judge_lag_ms"], Value::Null, "{body}");
}
