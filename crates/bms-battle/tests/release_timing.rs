//! S4 (docs/battle.md 21.7), real-time part: the host's `release_start` goes out at the decided
//! time (the release plus one way), not at the next 50 ms tick of the core loop.
//!
//! The deterministic part (the decided time is the session's next deadline, and `poll` at that
//! time does the work) is `s4_host_next_deadline_is_the_decided_release_time` in
//! `sync_start_session.rs`. This test runs the real app (the core loop with its timers) against a
//! scripted relay that plays the guest. The guest answers the host's ping 60 ms late, so the host
//! measures a round trip of about 60 ms and decides to start its own player 30 ms after it sent
//! `release`. The test reads both times: when the relay received `release` and when the fake
//! player received `release_start`. With the old loop the second came up to 50 ms late. The
//! median of five rounds is judged, so that one slow round on a busy machine does not fail it.
//!
//! The staggered `release` of an arena goes through the same loop; its decided times are the
//! `pending` list of the arena round, checked by `next_deadline` like the 1v1 one. It has no
//! real-time test of its own: an arena over the loopback has no controlled one-way times to
//! compare the arrivals with.

mod common;

use bms_battle::ServerHandle;
use bms_battle_proto::{ChartInfo, LinkEvent, PROTOCOL, PeerMessage, RelayResponse};
use common::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::tungstenite::Message;

const HOLDING_CAPS: &[&str] = &["query_chart", "start_chart", "start_hold"];
/// The guest answers a ping this late: the measured round trip is about this, one way is half.
const PONG_DELAY: Duration = Duration::from_millis(60);
const ROUNDS: usize = 5;

type Sink = Arc<
    Mutex<
        futures_util::stream::SplitSink<
            tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
            Message,
        >,
    >,
>;

async fn send_later(sink: &Sink, after: Duration, response: RelayResponse) {
    let sink = sink.clone();
    tokio::spawn(async move {
        tokio::time::sleep(after).await;
        let text = serde_json::to_string(&response).expect("response json");
        let _ = sink.lock().await.send(Message::Text(text)).await;
    });
}

fn peer(message: PeerMessage) -> RelayResponse {
    RelayResponse::Peer { data: serde_json::to_value(message).expect("peer json"), from: None }
}

/// A relay that holds one room for the host and plays the guest: it answers `propose` and
/// `ready`, answers pings late, and sends its own `start_ready` after the host's. It reports the
/// time at which the host's `release` arrived.
async fn scripted_relay() -> (std::net::SocketAddr, mpsc::UnboundedReceiver<Instant>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (release_tx, release_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else { return };
        let Ok(ws) = tokio_tungstenite::accept_async(stream).await else { return };
        let (sink, mut stream) = ws.split();
        let sink: Sink = Arc::new(Mutex::new(sink));
        while let Some(Ok(frame)) = stream.next().await {
            let Message::Text(text) = frame else { continue };
            let request: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            match request["type"].as_str().unwrap_or("") {
                "create" => {
                    // In this order: the tool must know the room before the guest comes.
                    let created = RelayResponse::Created {
                        room: "SCRIPT".to_string(),
                        capacity: None,
                        you: None,
                    };
                    let joined = RelayResponse::PeerJoined { name: "guest".to_string() };
                    let hello = PeerMessage::Hello {
                        build: None,
                        session: None,
                        protocol: PROTOCOL,
                        version: "test".to_string(),
                        name: "guest".to_string(),
                        engine: None,
                        app: None,
                        caps: vec!["sync_start".to_string()],
                    };
                    let sink = sink.clone();
                    tokio::spawn(async move {
                        for response in [created, joined, peer(hello)] {
                            let text = serde_json::to_string(&response).expect("response json");
                            let _ = sink.lock().await.send(Message::Text(text)).await;
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    });
                }
                "relay" => {
                    let data = &request["data"];
                    let round = data["round"].as_u64().unwrap_or(1) as u32;
                    match data["type"].as_str().unwrap_or("") {
                        "propose" => {
                            let have = PeerMessage::Have { round, available: true };
                            send_later(&sink, Duration::ZERO, peer(have)).await;
                        }
                        "ready" => {
                            let ready = PeerMessage::Ready { round, ready: true };
                            send_later(&sink, Duration::ZERO, peer(ready)).await;
                        }
                        "ping" => {
                            let id = data["id"].as_u64().unwrap_or(0) as u32;
                            send_later(&sink, PONG_DELAY, peer(PeerMessage::Pong { id })).await;
                        }
                        "start_ready" => {
                            let start_ready = PeerMessage::StartReady { round };
                            send_later(&sink, Duration::from_millis(20), peer(start_ready)).await;
                        }
                        "release" => {
                            let _ = release_tx.send(Instant::now());
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    });
    (addr, release_rx)
}

/// One round up to the release: how long after the relay got `release` did the host's player get
/// `release_start`?
async fn release_start_delay() -> Duration {
    let (relay_addr, mut release_rx) = scripted_relay().await;
    let chart: ChartInfo = chart();
    let mut host = App::start(300).await;
    host.bmz.set_caps(HOLDING_CAPS);
    host.bmz.open_select(Some(chart.clone())).await;
    configure(&mut host.ui, "host", &format!("ws://{relay_addr}/room")).await;
    host.ui.send(json!({"type": "create_room"})).await;
    host.ui.wait_for("guest in the room", |s| s["room"]["peer"]["name"] == "guest").await;
    host.ui
        .wait_for("candidate", |s| s["room"]["candidate"]["sha256"] == chart.sha256.as_str())
        .await;
    host.ui.send(json!({"type": "propose"})).await;
    host.ui.wait_for("proposed", |s| phase(s) == "proposed").await;
    host.bmz.answer_query(true).await;
    host.ui.wait_for("confirm", |s| phase(s) == "confirm").await;
    host.ui.send(json!({"type": "ready", "ready": true})).await;

    let start = host.bmz.expect_type("start_chart").await;
    assert_eq!(start["hold"], true, "the start is held");
    let request_id = start["request_id"].as_u64().expect("request_id");
    host.bmz.send(&LinkEvent::StartResult { request_id, ok: true, error: None }).await;
    host.bmz.send(&LinkEvent::StartReady { request_id }).await;
    host.bmz.expect_type("release_start").await;
    let at_player = Instant::now();
    let at_relay = tokio::time::timeout(WAIT, release_rx.recv())
        .await
        .expect("release reached the relay")
        .expect("release time");
    host.shutdown().await;
    at_player.saturating_duration_since(at_relay)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s4_host_release_start_comes_one_way_after_the_release_not_at_the_next_tick() {
    let mut delays = Vec::new();
    for _ in 0..ROUNDS {
        delays.push(release_start_delay().await);
    }
    delays.sort();
    println!("release_start delays after the release: {delays:?}");
    // One way is half of the 60 ms round trip: 30 ms (a little more with the time the loopback
    // and the loop take). The old loop added up to 50 ms to that.
    let median = delays[ROUNDS / 2];
    assert!(
        (Duration::from_millis(28)..=Duration::from_millis(37)).contains(&median),
        "release_start should come about 30 ms after release (decided time +-5 ms): {delays:?}"
    );
    let _: Option<ServerHandle> = None;
}
