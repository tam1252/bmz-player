//! T1 to T5 of docs/battle.md 22.6: the `tick` relay of rooms (22.2). Only a round of exactly
//! 2 players sends its `tick`s to the other members; a round of 3 or more sends none, but the
//! own gauge is still updated from every `tick` (22.2, arena `on_my_tick`).
//!
//! Observation points:
//! - the relay: a raw socket joins the arena room in the middle of a round (so it is not in the
//!   round) and records every `peer` frame the relay forwards to it. A `relay` without `to` reaches
//!   every other member, so the observer sees what each tool sends to the relay;
//! - the peer's BMZ: the `opponent_gauge` commands its own tool sends (2-player rounds and 1v1).
//!   The tool throttles them to one per 100 ms per change, so the ticks are spaced by 120 ms;
//! - the tool's own UI state: `room.round.players[seat]` (`gauge`, `ex`, `rank`, `final`, `left`).
//!
//! The 1v1 room (T1) has no third member, so T1 observes the peer's BMZ only.

mod common;

use bms_battle::ServerHandle;
use bms_battle_proto::{LinkEvent, PROTOCOL, PlayResult, Tick};
use common::arena::*;
use common::{App, FakeBmz, chart, form_room, phase, play_start, start_relay};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Timeout of one raw socket operation.
const RAW_WAIT: Duration = Duration::from_secs(5);
/// Spacing of the ticks a test sends: longer than the 100 ms gauge throttle of the peer.
const SPACING: Duration = Duration::from_millis(120);
/// A quiet window in which a tick that should not appear would have shown up.
const QUIET: Duration = Duration::from_millis(300);

/// Judge codes of the three players (EX 7, 3 and 6: the ranks are 1, 3 and 2).
const CODES: [[u8; 4]; 3] = [[0, 0, 1, 0], [0, 1, 2, 2], [1, 1, 0, 0]];

fn relay_url(relay: &ServerHandle) -> String {
    format!("ws://{}/room", relay.addr())
}

/// A `tick` a BMZ sends for `play_id` with `gauge` (`LinkEvent::Tick`).
fn tick_event(play_id: u64, index: u32, gauge: f32) -> LinkEvent {
    LinkEvent::Tick(Tick {
        play_id,
        time_us: 1_000_000 + i64::from(index) * 100_000,
        ex: 0,
        combo: 0,
        max_combo: 0,
        past_notes: 0,
        gauge,
        keys: 0,
        gauge_type: Some("normal".to_string()),
    })
}

/// Sends one tick per gauge value, spaced by `SPACING`.
async fn send_ticks(bmz: &mut FakeBmz, play_id: u64, gauges: &[f32]) {
    for (i, &gauge) in gauges.iter().enumerate() {
        bmz.send(&tick_event(play_id, i as u32, gauge)).await;
        sleep(SPACING).await;
    }
}

/// Ends a play begun with `play_begin`, with the result gauge `gauge`.
async fn finish_with_gauge(bmz: &mut FakeBmz, play_id: u64, codes: &[u8], gauge: f32) {
    bmz.send(&LinkEvent::PlayEnd { play_id, reason: "finished".to_string() }).await;
    let mut counts = [0_u32; 6];
    for &code in codes {
        counts[usize::from(code)] += 1;
    }
    bmz.send(&LinkEvent::Result(PlayResult {
        play_id,
        ex: ex_of_codes(codes),
        max_combo: codes.len() as u32,
        bp: counts[3] + counts[4],
        counts,
        clear: 5,
        gauge,
        score_rate: 50.0,
    }))
    .await;
    bmz.send(&LinkEvent::Scene { scene: "result".to_string() }).await;
}

/// A field of the player in `seat` of the round, or `null` when the seat is not in the round.
fn seat_field(state: &Value, seat: u64, key: &str) -> Value {
    round_players(state)
        .into_iter()
        .find(|p| p["seat"] == seat)
        .map_or(Value::Null, |p| p[key].clone())
}

/// `true` when every `(seat, ex)` of `want` is the EX of that seat in the round.
fn has_ex(state: &Value, want: &[(u64, u64)]) -> bool {
    want.iter().all(|&(seat, ex)| seat_field(state, seat, "ex") == ex)
}

/// The `gauge` field of each frame in `frames`, in order.
fn gauge_values(frames: &[&Value]) -> Vec<f64> {
    frames.iter().map(|f| f["gauge"].as_f64().expect("gauge")).collect()
}

/// The `opponent_gauge` commands among `frames`.
fn opponent_gauges(frames: &[Value]) -> Vec<&Value> {
    frames.iter().filter(|v| v["type"] == "opponent_gauge").collect()
}

/// The sorted, distinct seats (`from`) that sent a `kind` message among the relayed `log`.
fn seats_in(log: &[Value], kind: &str) -> Vec<u64> {
    let mut seats: Vec<u64> = log
        .iter()
        .filter(|v| v["type"] == "peer" && v["data"]["type"] == kind)
        .map(|v| v["from"].as_u64().expect("from"))
        .collect();
    seats.sort_unstable();
    seats.dedup();
    seats
}

// ----- a raw member of the relay ----------------------------------------------------------------

/// A raw socket of `/room` that joined an arena room and records the frames the relay forwards
/// to it (the relay's wire shape, not a tool).
struct Observer {
    ws: Ws,
    /// Every frame after the `joined` reply, in arrival order.
    log: Vec<Value>,
}

impl Observer {
    /// Joins the arena room `code` as `arena: true` and returns once `joined` arrived.
    async fn join(addr: SocketAddr, code: &str) -> Observer {
        let (mut ws, _) = timeout(RAW_WAIT, connect_async(format!("ws://{addr}/room")))
            .await
            .expect("connect timed out")
            .expect("connect to relay");
        let request = json!({
            "type": "join",
            "protocol": PROTOCOL,
            "room": code,
            "name": "observer",
            "arena": true,
        });
        timeout(RAW_WAIT, ws.send(Message::Text(request.to_string())))
            .await
            .expect("send timed out")
            .expect("send to relay");
        let mut observer = Observer { ws, log: Vec::new() };
        observer.read_until("joined", |log| log.iter().any(|v| v["type"] == "joined")).await;
        observer
    }

    /// Records the frames that arrive within `dur`.
    async fn read_for(&mut self, dur: Duration) {
        let deadline = Instant::now() + dur;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match timeout(left, self.ws.next()).await {
                Err(_) | Ok(None) => break,
                Ok(Some(Ok(Message::Text(text)))) => {
                    self.log.push(serde_json::from_str(&text).expect("relay frame is JSON"));
                }
                Ok(Some(Ok(_))) => continue,
                Ok(Some(Err(err))) => panic!("observer error: {err}"),
            }
        }
    }

    /// Records frames until `pred` holds on the log. Waits at most `LONG` for the next frame.
    async fn read_until(&mut self, what: &str, pred: impl Fn(&[Value]) -> bool) {
        loop {
            if pred(&self.log) {
                return;
            }
            match timeout(LONG, self.ws.next()).await {
                Ok(Some(Ok(Message::Text(text)))) => {
                    self.log.push(serde_json::from_str(&text).expect("relay frame is JSON"));
                }
                Ok(Some(Ok(_))) => continue,
                Ok(other) => panic!("observer ended while waiting for {what}: {other:?}"),
                Err(_) => panic!("observer timed out waiting for {what}; log: {:?}", self.log),
            }
        }
    }

    /// The `peer` frames the relay forwarded whose `data.type` is `kind`.
    fn peer(&self, kind: &str) -> Vec<&Value> {
        self.log.iter().filter(|v| v["type"] == "peer" && v["data"]["type"] == kind).collect()
    }

    /// The seats (`from`) of the forwarded `kind` messages, in order.
    fn senders(&self, kind: &str) -> Vec<u64> {
        self.peer(kind).iter().map(|v| v["from"].as_u64().expect("from")).collect()
    }

    /// The `gauge` of the forwarded `tick` messages, in order.
    fn tick_gauges(&self) -> Vec<f64> {
        self.peer("tick").iter().map(|v| v["data"]["gauge"].as_f64().expect("tick gauge")).collect()
    }

    /// Asserts that the relay forwarded no `tick` so far.
    fn assert_no_tick(&self) {
        assert!(self.peer("tick").is_empty(), "a tick reached the relay: {:?}", self.peer("tick"));
    }
}

// ----- rounds -----------------------------------------------------------------------------------

/// Starts a round from the picker: candidate, propose, confirm, ready.
async fn start_round(tools: &mut [Tool], picker: usize) {
    wait_candidate(&mut tools[picker]).await;
    propose(&mut tools[picker]).await;
    wait_phase(tools, "confirm").await;
    ready_all(tools).await;
}

/// `players` tools with `opponent` and `arena` in one arena room (capacity 4), with a round of
/// them playing. An observer joins in the middle of the round, so it is not in the round.
async fn arena_round_playing(relay: &ServerHandle, players: usize) -> (Vec<Tool>, Observer) {
    let url = relay_url(relay);
    let mut tools = Vec::new();
    for i in 1..=players {
        tools.push(Tool::scripted(&url, &format!("p{i}"), &["opponent", "arena"]).await);
    }
    let code = create_room(&mut tools[0], 4).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, players).await;
    start_round(&mut tools, 0).await;
    wait_phase(&mut tools, "playing").await;
    let observer = Observer::join(relay.addr(), &code).await;
    (tools, observer)
}

// ----- T1 ---------------------------------------------------------------------------------------

/// T1: in a 1v1 room every `tick` the player sends reaches the peer, as before. The peer's BMZ
/// gets one `opponent_gauge` per tick (the ticks are spaced past the 100 ms throttle).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t1_one_versus_one_room_sends_every_tick_to_the_peer() {
    let relay = start_relay().await;
    let relay_url = relay_url(&relay);
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;

    form_room(&mut host.ui, &mut guest.ui, &relay_url).await;
    host.ui
        .wait_for("host sees candidate", |s| {
            s["room"]["candidate"]["sha256"] == chart().sha256.as_str()
        })
        .await;
    host.ui.send(json!({"type": "propose"})).await;
    host.ui.wait_for("host proposed", |s| phase(s) == "proposed").await;
    host.bmz.answer_query(true).await;
    guest.bmz.answer_query(true).await;
    host.ui.wait_for("host confirm", |s| phase(s) == "confirm").await;
    guest.ui.wait_for("guest confirm", |s| phase(s) == "confirm").await;
    host.ui.send(json!({"type": "ready", "ready": true})).await;
    guest.ui.send(json!({"type": "ready", "ready": true})).await;
    host.bmz.expect_type("arm").await;
    guest.bmz.expect_type("arm").await;
    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    host.ui.wait_for("host playing", |s| phase(s) == "playing").await;
    guest.ui.wait_for("guest playing", |s| phase(s) == "playing").await;

    // Both players start play 1; the host sends five ticks with distinct gauges.
    host.bmz.send(&LinkEvent::PlayStart(play_start(1, 4))).await;
    guest.bmz.send(&LinkEvent::PlayStart(play_start(1, 4))).await;
    let sent = [10.0_f32, 20.5, 30.0, 40.25, 50.0];
    send_ticks(&mut host.bmz, 1, &sent).await;

    let frames = guest.bmz.take_all_for(QUIET).await;
    let got = opponent_gauges(&frames);
    let expected: Vec<f64> = sent.iter().map(|&g| f64::from(g)).collect();
    assert_eq!(gauge_values(&got), expected, "guest's opponent_gauge: {got:?}");

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

// ----- T2 ---------------------------------------------------------------------------------------

/// T2: in an arena room with exactly 2 players every `tick` of player 1 reaches player 2, and
/// player 2's BMZ gets the matching `opponent_gauge`s. The observer sees the same ticks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t2_two_players_in_an_arena_room_send_every_tick() {
    let relay = start_relay().await;
    let (mut tools, mut observer) = arena_round_playing(&relay, 2).await;
    play_begin(tools[0].fake(), 1, &CODES[0]).await;
    play_begin(tools[1].fake(), 1, &CODES[1]).await;

    let sent = [10.0_f32, 20.5, 30.0, 40.25, 50.0];
    send_ticks(tools[0].fake(), 1, &sent).await;
    let expected: Vec<f64> = sent.iter().map(|&g| f64::from(g)).collect();

    // Player 2's BMZ gets one opponent_gauge per tick, in order.
    let frames = tools[1].fake().take_all_for(QUIET).await;
    let got = opponent_gauges(&frames);
    assert_eq!(gauge_values(&got), expected, "player 2's opponent_gauge: {got:?}");

    // The relay carried every tick of player 1 to the other members.
    observer.read_for(QUIET).await;
    assert_eq!(observer.tick_gauges(), expected, "relayed ticks");
    assert_eq!(observer.senders("tick"), vec![1; sent.len()]);

    finish_with_gauge(tools[0].fake(), 1, &CODES[0], 60.0).await;
    finish_with_gauge(tools[1].fake(), 1, &CODES[1], 60.0).await;
    wait_phase(&mut tools, "finished").await;
    finish_all(tools).await;
    relay.shutdown().await;
}

// ----- T3 ---------------------------------------------------------------------------------------

/// T3: in an arena round of 3 players no `tick` reaches the relay during the play. `judges` and
/// `result` do arrive; the scores and ranks advance; the result gauge of each player is the value
/// of its `result`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t3_three_players_send_no_tick_but_judges_and_result() {
    let relay = start_relay().await;
    let (mut tools, mut observer) = arena_round_playing(&relay, 3).await;
    let results = [73.5_f32, 40.25, 55.0];

    for (i, tool) in tools.iter_mut().enumerate() {
        let bmz = tool.fake();
        play_begin(bmz, 1, &CODES[i]).await;
        send_ticks(bmz, 1, &[12.5, 25.0, 37.5]).await;
    }

    // The judges of all three players arrive at the relay; no tick does.
    observer.read_until("judges of 3 seats", |log| seats_in(log, "judges") == [1, 2, 3]).await;
    observer.read_for(QUIET).await;
    observer.assert_no_tick();

    // Each tool counts the judges: EX 7, 3 and 6, so the ranks are 1, 3 and 2.
    let ex = [(1_u64, 7_u64), (2, 3), (3, 6)];
    for tool in tools.iter_mut() {
        tool.ui.wait_for("EX of the three players", |s| has_ex(s, &ex)).await;
        let state = &tool.ui.state;
        for (seat, rank) in expected_ranks(&ex) {
            assert_eq!(seat_field(state, seat, "rank"), rank, "rank mid-play: {state}");
        }
    }

    for (i, tool) in tools.iter_mut().enumerate() {
        finish_with_gauge(tool.fake(), 1, &CODES[i], results[i]).await;
    }
    wait_phase(&mut tools, "finished").await;
    observer.read_until("result of 3 seats", |log| seats_in(log, "result") == [1, 2, 3]).await;
    observer.assert_no_tick();

    for tool in tools.iter_mut() {
        let state = &tool.ui.state;
        for (i, &(seat, _)) in ex.iter().enumerate() {
            assert_eq!(seat_field(state, seat, "gauge"), f64::from(results[i]), "{state}");
        }
        assert_final_ranks(state);
    }
    // The BMZs of a 3-player round are not sent a peer's gauge (22.1).
    for tool in tools.iter_mut() {
        let frames = tool.fake().take_all_for(QUIET).await;
        assert!(
            opponent_gauges(&frames).is_empty(),
            "opponent_gauge in a 3-player round: {frames:?}"
        );
    }
    finish_all(tools).await;
    relay.shutdown().await;
}

// ----- T4 ---------------------------------------------------------------------------------------

/// T4: in an arena round of 3 players a tick that is not sent to the relay still sets the own
/// gauge of the tool. The other tools do not show it during the play.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t4_unsent_tick_still_updates_the_own_gauge() {
    let relay = start_relay().await;
    let (mut tools, mut observer) = arena_round_playing(&relay, 3).await;
    for (i, tool) in tools.iter_mut().enumerate() {
        play_begin(tool.fake(), 1, &CODES[i]).await;
    }
    send_ticks(tools[0].fake(), 1, &[12.5, 25.0, 37.5]).await;

    // The own state of player 1 shows the last tick.
    tools[0].ui.wait_for("own gauge 37.5", |s| seat_field(s, 1, "gauge") == 37.5).await;
    observer.read_for(QUIET).await;
    observer.assert_no_tick();

    // Player 2 does not show the gauge of player 1 during the play (22.3).
    let state = &tools[1].ui.state;
    assert_ne!(seat_field(state, 1, "gauge"), 37.5, "{state}");

    for (i, tool) in tools.iter_mut().enumerate() {
        finish_with_gauge(tool.fake(), 1, &CODES[i], 60.0).await;
    }
    wait_phase(&mut tools, "finished").await;
    finish_all(tools).await;
    relay.shutdown().await;
}

// ----- T5 ---------------------------------------------------------------------------------------

/// T5: a round that starts with 3 players sends no `tick` after one of them leaves in the middle
/// of the round. The next round has 2 players, and its ticks are sent to the peer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t5_leaver_keeps_the_round_without_ticks_and_next_two_player_round_sends() {
    let relay = start_relay().await;
    let (mut tools, mut observer) = arena_round_playing(&relay, 3).await;

    // Player 3 plays one judge and leaves; players 1 and 2 play on.
    play_begin(tools[2].fake(), 1, &[0]).await;
    play_begin(tools[0].fake(), 1, &CODES[0]).await;
    play_begin(tools[1].fake(), 1, &CODES[1]).await;
    tools[2].ui.send(json!({"type": "leave_room"})).await;
    tools[0].ui.wait_for("player 3 left", |s| seat_field(s, 3, "left") == true).await;

    send_ticks(tools[0].fake(), 1, &[10.0, 20.0, 30.0]).await;
    observer.read_for(QUIET).await;
    observer.assert_no_tick();

    finish_with_gauge(tools[0].fake(), 1, &CODES[0], 60.0).await;
    finish_with_gauge(tools[1].fake(), 1, &CODES[1], 60.0).await;
    wait_phase(&mut tools[..2], "finished").await;

    // The observer and player 3 leave; round 2 has the 2 players only.
    drop(observer);
    tools.remove(2).finish().await;
    next_round_all(&mut tools).await;
    for tool in tools.iter_mut() {
        tool.ui
            .wait_for("idle round 2", |s| phase(s) == "idle" && s["room"]["round"]["number"] == 2)
            .await;
    }
    let picker_seat = tools[0].ui.state["room"]["picker"].as_u64().expect("picker seat");
    let picker = usize::try_from(picker_seat - 1).expect("picker index");
    start_round(&mut tools, picker).await;
    wait_phase(&mut tools, "playing").await;
    assert_eq!(round_players(&tools[0].ui.state).len(), 2, "{}", tools[0].ui.state);

    play_begin(tools[0].fake(), 2, &CODES[0]).await;
    play_begin(tools[1].fake(), 2, &CODES[1]).await;
    let sent = [5.0_f32, 6.5, 8.0];
    send_ticks(tools[0].fake(), 2, &sent).await;
    let frames = tools[1].fake().take_all_for(QUIET).await;
    let got = opponent_gauges(&frames);
    let expected: Vec<f64> = sent.iter().map(|&g| f64::from(g)).collect();
    assert_eq!(gauge_values(&got), expected, "player 2's opponent_gauge: {got:?}");

    finish_with_gauge(tools[0].fake(), 2, &CODES[0], 60.0).await;
    finish_with_gauge(tools[1].fake(), 2, &CODES[1], 60.0).await;
    wait_phase(&mut tools, "finished").await;
    finish_all(tools).await;
    relay.shutdown().await;
}

// ----- the ranks of a finished round ------------------------------------------------------------

/// The rank of every player of a finished round is the competition rank of its EX score.
fn assert_final_ranks(state: &Value) {
    let values: Vec<(u64, u64)> = round_players(state)
        .iter()
        .map(|p| (p["seat"].as_u64().expect("seat"), p["ex"].as_u64().expect("ex")))
        .collect();
    for (seat, rank) in expected_ranks(&values) {
        assert_eq!(seat_field(state, seat, "rank"), rank, "{state}");
    }
}
