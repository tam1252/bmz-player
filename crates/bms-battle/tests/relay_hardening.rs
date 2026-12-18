//! H-T1 to H-T10 of docs/battle-public-relay.md section 17.8: the hardening of the public relay.
//! H-T1 to H-T6 test the delivered-bytes limits of 17.2 (one connection, one address, the whole
//! server, rooms of 2 and of 3 members, a real round and a 20,000-note `play_start`). H-T7 tests
//! the arguments of 17.3 through the built binary. H-T8 and H-T9 test `/admin` behind the tunnel
//! (17.4) and `reports pull` over `ws://`. H-T10 tests the relays that keep no limits.
//!
//! Every relay listens on 127.0.0.1 with a temporary data folder. Amounts and rates are replaced
//! with small values where the spec says so. Every wait has a timeout, and every child process is
//! killed through its own handle.

mod common;

use bms_battle::ServerHandle;
use bms_battle::relay::{self, Limits, PublicConfig, PublicControl, RelayConfig};
use bms_battle::reports_cli::{PullOptions, pull};
use bms_battle::sim::{self, SimOptions, SimStats};
use common::{form_room, phase, start_server};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::io::Read;
use std::net::{SocketAddr, TcpStream as StdTcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const WAIT: Duration = Duration::from_secs(5);
/// Long enough for a 1.5 s synthetic song plus the countdown on a busy machine.
const LONG: Duration = Duration::from_secs(30);
/// 32 characters: the shortest password that enables `/admin`.
const TOKEN: &str = "0123456789abcdefghijklmnopqrstuv";
const BIN: &str = env!("CARGO_BIN_EXE_bms-battle");

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

// ----- helpers --------------------------------------------------------------------------------

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bmz-ht-{name}-{}-{:x}",
        std::process::id(),
        bms_battle::random_u64()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn clean(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

// The refusal of an upgrade is returned as is, so that the tests can read its status.
#[allow(clippy::result_large_err)]
async fn connect_with(
    addr: SocketAddr,
    path: &str,
    headers: &[(&'static str, &str)],
) -> Result<Ws, tungstenite::Error> {
    let mut request = format!("ws://{addr}{path}").into_client_request()?;
    for (name, value) in headers {
        request.headers_mut().insert(*name, value.parse().expect("header value"));
    }
    let (ws, _) = timeout(WAIT, connect_async(request)).await.expect("connect timed out")?;
    Ok(ws)
}

async fn ws(addr: SocketAddr, path: &str) -> Ws {
    connect_with(addr, path, &[]).await.expect("connect")
}

/// The HTTP status of a refused WebSocket upgrade.
fn refused_status(err: &tungstenite::Error) -> Option<u16> {
    match err {
        tungstenite::Error::Http(response) => Some(response.status().as_u16()),
        _ => None,
    }
}

async fn next_json(ws: &mut Ws) -> Value {
    loop {
        match timeout(WAIT, ws.next()).await.expect("timed out waiting for a frame") {
            Some(Ok(Message::Text(text))) => return serde_json::from_str(&text).expect("json"),
            Some(Ok(_)) => continue,
            other => panic!("connection ended: {other:?}"),
        }
    }
}

async fn ask(ws: &mut Ws, request: Value) -> Value {
    ws.send(Message::Text(request.to_string())).await.expect("send");
    next_json(ws).await
}

/// True when the server has closed the connection (no further text frame).
async fn closed(ws: &mut Ws) -> bool {
    match timeout(WAIT, ws.next()).await.expect("timed out waiting for close") {
        None | Some(Err(_)) | Some(Ok(Message::Close(_))) => true,
        Some(Ok(_)) => false,
    }
}

/// Panics when a `peer` frame arrives within `dur`; other frames (such as `peer_left`) are fine.
async fn no_peer_frame_within(ws: &mut Ws, dur: Duration) {
    let deadline = Instant::now() + dur;
    while let Ok(next) =
        timeout(deadline.saturating_duration_since(Instant::now()), ws.next()).await
    {
        if let Some(Ok(Message::Text(text))) = next {
            let value: Value = serde_json::from_str(&text).expect("json");
            assert_ne!(value["type"], "peer", "a frame was delivered that should be refused");
        } else {
            break;
        }
    }
}

/// `start_public` with the limits changed by `f`; the default configuration otherwise.
async fn start_public_with(
    dir: &Path,
    f: impl FnOnce(&mut Limits),
) -> (ServerHandle, PublicControl) {
    let mut cfg = PublicConfig::new(dir.to_path_buf());
    f(&mut cfg.limits);
    relay::start_public("127.0.0.1:0".parse().expect("addr"), RelayConfig::default(), cfg)
        .await
        .expect("start public relay")
}

/// The text of every `relay/*.jsonl` file of `dir`, joined.
fn relay_log_text(dir: &Path) -> String {
    let mut text = String::new();
    if let Ok(entries) = std::fs::read_dir(dir.join("relay")) {
        for entry in entries.flatten() {
            text.push_str(&std::fs::read_to_string(entry.path()).unwrap_or_default());
        }
    }
    text
}

/// True when the operations log has a `limit` line of `kind`.
fn has_limit(text: &str, kind: &str) -> bool {
    text.lines().any(|line| {
        line.contains("\"event\":\"limit\"") && line.contains(&format!("\"kind\":\"{kind}\""))
    })
}

/// Flushes the operations log and reads it until `done` is true (or the timeout passes).
async fn log_until(control: &PublicControl, dir: &Path, done: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + WAIT * 2;
    loop {
        control.flush_oplog();
        let text = relay_log_text(dir);
        if done(&text) || Instant::now() > deadline {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The operations log as it is after one flush (for checks that something did not happen).
fn flushed_log(control: &PublicControl, dir: &Path) -> String {
    control.flush_oplog();
    relay_log_text(dir)
}

/// A `relay` frame of exactly `len` bytes.
fn relay_frame(len: usize) -> String {
    let head = r#"{"type":"relay","data":{"p":""}}"#;
    assert!(len >= head.len(), "frame too short");
    let text = format!(r#"{{"type":"relay","data":{{"p":"{}"}}}}"#, "x".repeat(len - head.len()));
    assert_eq!(text.len(), len);
    text
}

/// An `info` frame of exactly `len` bytes (the extra key is ignored by the relay).
fn info_frame(len: usize) -> String {
    let head = r#"{"type":"info","pad":""}"#;
    assert!(len >= head.len(), "frame too short");
    let text = format!(r#"{{"type":"info","pad":"{}"}}"#, "x".repeat(len - head.len()));
    assert_eq!(text.len(), len);
    text
}

/// The `create` frame of a room of `capacity` members.
fn create_text(capacity: usize) -> String {
    format!(r#"{{"type":"create","protocol":1,"name":"host","capacity":{capacity}}}"#)
}

/// A room with its host and its guests (`members - 1`), every member having drained the
/// notices of the joins that came after it. A room of more than 2 members is an arena room: its
/// joiners say `"arena": true` and the others get `member_joined` (docs/battle-arena.md 11.3).
struct Room {
    host: Ws,
    guests: Vec<Ws>,
}

async fn room_of(addr: SocketAddr, members: usize) -> Room {
    let arena = members > 2;
    let notice = if arena { "member_joined" } else { "peer_joined" };
    let mut host = ws(addr, "/room").await;
    host.send(Message::Text(create_text(members))).await.expect("create");
    let created = next_json(&mut host).await;
    assert_eq!(created["type"], "created", "{created}");
    let code = created["room"].as_str().expect("room code").to_string();
    let mut guests: Vec<Ws> = Vec::new();
    for _ in 1..members {
        let mut guest = ws(addr, "/room").await;
        let join =
            json!({"type": "join", "protocol": 1, "room": code, "name": "g", "arena": arena});
        let joined = ask(&mut guest, join).await;
        assert_eq!(joined["type"], "joined", "{joined}");
        assert_eq!(next_json(&mut host).await["type"], notice);
        for earlier in guests.iter_mut() {
            assert_eq!(next_json(earlier).await["type"], notice);
        }
        guests.push(guest);
    }
    Room { host, guests }
}

/// Sends one relay from `host` and reports whether `guest` got it (true) or `host` got
/// `rate_limited` (false). A refused sender is closed by the relay, so the guest then sees the
/// sender leave; the `rate_limited` of the sender is checked in that case too.
async fn relay_outcome(host: &mut Ws, guest: &mut Ws, frame: String) -> bool {
    host.send(Message::Text(frame)).await.expect("send relay");
    let refused = json!({"type": "error", "code": "rate_limited"});
    tokio::select! {
        // The sender's answer first: a refusal is queued for it before the room learns of it.
        biased;
        value = next_json(host) => {
            assert_eq!(value, refused);
            false
        }
        value = next_json(guest) => {
            if value["type"] == "peer" {
                return true;
            }
            assert!(
                matches!(value["type"].as_str(), Some("peer_left" | "member_left")),
                "unexpected frame for the guest: {value}"
            );
            assert_eq!(next_json(host).await, refused);
            false
        }
    }
}

/// Sends relays of `frame_len` bytes from the host of a room of `members` members, whose
/// connection budget is the create frame plus `extra_bytes`, until one is refused. Returns how
/// many were delivered to the first guest.
async fn relays_until_limited(
    dir: &Path,
    members: usize,
    frame_len: usize,
    extra_bytes: usize,
) -> usize {
    let create = create_text(members);
    let capacity = (create.len() + extra_bytes) as u64;
    let (handle, _) = start_public_with(dir, |l| {
        l.out_conn_capacity = capacity;
        l.out_conn_refill = 1;
    })
    .await;
    let mut room = room_of(handle.addr(), members).await;
    let mut delivered = 0;
    while delivered < 20 {
        if !relay_outcome(&mut room.host, &mut room.guests[0], relay_frame(frame_len)).await {
            handle.shutdown().await;
            return delivered;
        }
        delivered += 1;
    }
    panic!("the relay never refused a frame");
}

// ----- H-T1 to H-T3: the delivered bytes of one connection (17.2) -----------------------------

/// H-T1: in a 2-member room, a `relay` is charged its size times 1. With room for the create and
/// three frames, the fourth is refused with `rate_limited`, the connection is closed, and the
/// operations log has `limit` with kind `out_conn`.
#[tokio::test]
async fn ht01_two_member_room_charges_each_relay_once_and_refuses_over_the_capacity() {
    let dir = temp_dir("ht01");
    let frame_len = 500;
    let create = create_text(2);
    let capacity = (create.len() + 3 * frame_len) as u64;
    let (handle, control) = start_public_with(&dir, |l| {
        l.out_conn_capacity = capacity;
        l.out_conn_refill = 1;
    })
    .await;
    let mut room = room_of(handle.addr(), 2).await;

    for _ in 0..3 {
        assert!(relay_outcome(&mut room.host, &mut room.guests[0], relay_frame(frame_len)).await);
    }
    // The fourth frame needs `frame_len` bytes, and only a byte or two has come back.
    assert!(!relay_outcome(&mut room.host, &mut room.guests[0], relay_frame(frame_len)).await);
    assert!(closed(&mut room.host).await, "the refused connection is closed");
    // The refused frame was not delivered to the guest.
    no_peer_frame_within(&mut room.guests[0], Duration::from_millis(200)).await;

    let text = log_until(&control, &dir, |t| has_limit(t, "out_conn")).await;
    assert!(has_limit(&text, "out_conn"), "no limit line with out_conn in:\n{text}");
    handle.shutdown().await;
    clean(&dir);
}

/// H-T2: in a room of 3 members a `relay` is charged its size times the 2 recipients. Capacity
/// for the create plus 5 frames: a 2-member room delivers 5 frames, a 3-member room only 2.
#[tokio::test]
async fn ht02_three_member_room_charges_each_relay_per_recipient() {
    let frame_len = 500;
    let two = temp_dir("ht02-two");
    let delivered_two = relays_until_limited(&two, 2, frame_len, 5 * frame_len).await;
    assert_eq!(delivered_two, 5, "a 2-member room delivers 5 frames of this size");
    clean(&two);

    let three = temp_dir("ht02-three");
    let create = create_text(3);
    let capacity = (create.len() + 5 * frame_len) as u64;
    let (handle, _) = start_public_with(&three, |l| {
        l.out_conn_capacity = capacity;
        l.out_conn_refill = 1;
    })
    .await;
    let mut room = room_of(handle.addr(), 3).await;
    // Each frame costs 2 x frame_len, so two frames fit (4 of the 5) and the third does not.
    assert!(relay_outcome(&mut room.host, &mut room.guests[0], relay_frame(frame_len)).await);
    assert!(relay_outcome(&mut room.host, &mut room.guests[0], relay_frame(frame_len)).await);
    assert!(!relay_outcome(&mut room.host, &mut room.guests[0], relay_frame(frame_len)).await);
    // The two frames that fit reached the second guest too.
    for _ in 0..2 {
        assert_eq!(next_json(&mut room.guests[1]).await["type"], "peer");
    }
    handle.shutdown().await;
    clean(&three);
}

/// H-T3: used bytes come back with time, and never more than the capacity. The connection's
/// bucket holds the create plus one frame and refills at two frames per second: a relay after
/// 0.6 s passes (the refill), and after 2 s a frame passes once more, but the bucket is capped,
/// so the frame after that is refused.
#[tokio::test]
async fn ht03_used_bytes_come_back_with_time_and_never_above_the_capacity() {
    let dir = temp_dir("ht03");
    let frame_len = 400;
    let create = create_text(2);
    let capacity = (create.len() + frame_len) as u64;
    let refill = (2 * frame_len) as u64;
    let (handle, _) = start_public_with(&dir, |l| {
        l.out_conn_capacity = capacity;
        l.out_conn_refill = refill;
    })
    .await;
    let mut room = room_of(handle.addr(), 2).await;

    // Empty after this one.
    assert!(relay_outcome(&mut room.host, &mut room.guests[0], relay_frame(frame_len)).await);
    tokio::time::sleep(Duration::from_millis(600)).await;
    // 0.6 s x 800 bytes/s = 480 bytes are back: enough for one more frame.
    assert!(relay_outcome(&mut room.host, &mut room.guests[0], relay_frame(frame_len)).await);
    tokio::time::sleep(Duration::from_secs(2)).await;
    // Two seconds would give back 1600 bytes, but the bucket holds at most the capacity.
    assert!(relay_outcome(&mut room.host, &mut room.guests[0], relay_frame(frame_len)).await);
    // Only the create frame's bytes are left in the bucket (less than one frame): this one is
    // refused, which shows that the two seconds were not counted above the capacity.
    assert!(!relay_outcome(&mut room.host, &mut room.guests[0], relay_frame(frame_len)).await);
    handle.shutdown().await;
    clean(&dir);
}

// ----- H-T4, H-T5: the address and the whole server (17.2) ------------------------------------

/// H-T4: two connections from one address share its bucket. When their sum passes the amount of
/// the address, the connection that crossed it is closed with `out_ip`; the other one stays and
/// works again once the bytes came back.
#[tokio::test]
async fn ht04_address_sum_closes_only_the_connection_that_crossed_it() {
    let dir = temp_dir("ht04");
    let (handle, control) = start_public_with(&dir, |l| {
        l.out_ip_capacity = 10_000;
        l.out_ip_refill = 4_000;
    })
    .await;
    let addr = handle.addr();
    // Both connections come from 127.0.0.1, so they share one address.
    let mut a = ws(addr, "/room").await;
    let mut b = ws(addr, "/room").await;
    let frame = 3_000;
    assert_eq!(ask_raw(&mut a, info_frame(frame)).await["type"], "info");
    assert_eq!(ask_raw(&mut b, info_frame(frame)).await["type"], "info");
    assert_eq!(ask_raw(&mut a, info_frame(frame)).await["type"], "info");
    // 9,000 of 10,000 bytes are used; this frame of b crosses the amount.
    assert_eq!(
        ask_raw(&mut b, info_frame(frame)).await,
        json!({"type": "error", "code": "rate_limited"})
    );
    assert!(closed(&mut b).await, "the connection that crossed the amount is closed");

    // The other connection stays: after 1.5 s (6,000 bytes back) it works again.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(ask_raw(&mut a, info_frame(frame)).await["type"], "info");

    let text = log_until(&control, &dir, |t| has_limit(t, "out_ip")).await;
    assert!(has_limit(&text, "out_ip"), "no limit line with out_ip in:\n{text}");
    handle.shutdown().await;
    clean(&dir);
}

/// Sends a text frame that is already built and returns the answer.
async fn ask_raw(ws: &mut Ws, text: String) -> Value {
    ws.send(Message::Text(text)).await.expect("send");
    next_json(ws).await
}

/// H-T5: past the amount of the whole server, the connection that crossed it is closed with
/// `out_server`; for the set time `create` gets `server_full` (the connection stays), and after
/// that time rooms can be created again. The other connection keeps working.
#[tokio::test]
async fn ht05_server_wide_overrun_closes_the_crossing_connection_and_refuses_create_for_a_while() {
    let dir = temp_dir("ht05");
    let (handle, control) = start_public_with(&dir, |l| {
        l.out_server_capacity = 10_000;
        l.out_server_refill = 1_000;
        l.server_full_after = Duration::from_secs(2);
    })
    .await;
    let addr = handle.addr();
    let mut a = ws(addr, "/room").await;
    let mut b = ws(addr, "/room").await;
    assert_eq!(ask_raw(&mut a, info_frame(6_000)).await["type"], "info");
    // 6,000 more than the 4,000 left: b crosses the server-wide amount.
    assert_eq!(
        ask_raw(&mut b, info_frame(6_000)).await,
        json!({"type": "error", "code": "rate_limited"})
    );
    assert!(closed(&mut b).await, "the crossing connection is closed");
    let overrun = Instant::now();

    let mut c = ws(addr, "/room").await;
    let create = json!({"type": "create", "protocol": 1, "name": "c"});
    assert_eq!(ask(&mut c, create.clone()).await, json!({"type": "error", "code": "server_full"}));
    // The connection stays, and so does its right to ask again.
    assert_eq!(ask(&mut c, create.clone()).await, json!({"type": "error", "code": "server_full"}));
    // The other connection is not closed.
    assert_eq!(ask_raw(&mut a, info_frame(40)).await["type"], "info");

    // After the set time (2 s from the overrun) the room can be created.
    let wait_until = overrun + Duration::from_millis(2_500);
    tokio::time::sleep(wait_until.saturating_duration_since(Instant::now())).await;
    assert_eq!(ask(&mut c, create).await["type"], "created");

    let text = log_until(&control, &dir, |t| has_limit(t, "out_server")).await;
    assert!(has_limit(&text, "out_server"), "no limit line with out_server in:\n{text}");
    handle.shutdown().await;
    clean(&dir);
}

// ----- H-T6: a real round and a big play_start with the default limits -----------------------

fn sim_options(port: u16, name: &str) -> SimOptions {
    let mut opts = SimOptions::new(port);
    opts.name = name.to_string();
    opts.song_duration = Duration::from_millis(1500);
    opts.start_delay = Duration::from_millis(100);
    opts.chart_index = 0;
    opts
}

/// H-T6 (1): one round between two sims, through two tools and a public relay with the default
/// limits. The round finishes, and the operations log has no `limit` line.
#[tokio::test]
async fn ht06_real_round_through_a_public_relay_with_default_limits_is_not_limited() {
    let dir = temp_dir("ht06-round");
    let (handle, control) = start_public_with(&dir, |_| {}).await;
    let relay_url = format!("ws://{}/room", handle.addr());
    let mut host = start_server(200).await;
    let mut guest = start_server(200).await;
    let host_sim = tokio::spawn(sim::run_with_stats(
        sim_options(host.handle.addr().port(), "sim-host"),
        Arc::new(SimStats::default()),
    ));
    let guest_sim = tokio::spawn(sim::run_with_stats(
        sim_options(guest.handle.addr().port(), "sim-guest"),
        Arc::new(SimStats::default()),
    ));

    form_room(&mut host.ui, &mut guest.ui, &relay_url).await;
    // The picker proposes once its sim has reported the candidate.
    host.ui
        .wait_for_within(LONG, "candidate", |s| {
            s["room"]["candidate"]["sha256"].is_string() && phase(s) == "idle"
        })
        .await;
    host.ui.send(json!({"type": "propose"})).await;
    host.ui.wait_for_within(LONG, "confirm (host)", |s| phase(s) == "confirm").await;
    guest.ui.wait_for_within(LONG, "confirm (guest)", |s| phase(s) == "confirm").await;
    host.ui.send(json!({"type": "ready", "ready": true})).await;
    guest.ui.send(json!({"type": "ready", "ready": true})).await;
    let host_state =
        host.ui.wait_for_within(LONG, "finished (host)", |s| phase(s) == "finished").await;
    let guest_state =
        guest.ui.wait_for_within(LONG, "finished (guest)", |s| phase(s) == "finished").await;
    let sum = |w: &Value| {
        w["me"].as_u64().unwrap_or(0)
            + w["peer"].as_u64().unwrap_or(0)
            + w["draws"].as_u64().unwrap_or(0)
    };
    assert_eq!(sum(&host_state["room"]["wins"]), 1, "host: {host_state}");
    assert_eq!(sum(&guest_state["room"]["wins"]), 1, "guest: {guest_state}");

    host_sim.abort();
    guest_sim.abort();
    drop(host.ui);
    drop(guest.ui);
    host.handle.shutdown().await;
    guest.handle.shutdown().await;

    let text = flushed_log(&control, &dir);
    assert!(!text.contains("\"event\":\"limit\""), "a round was limited:\n{text}");
    handle.shutdown().await;
    clean(&dir);
}

/// H-T6 (2): a `relay` of a 20,000-note `play_start` (about 500 KB) in an 8-member room passes
/// with the default limits: all 7 others get it, and the sender stays connected.
#[tokio::test]
async fn ht06_play_start_of_20000_notes_in_an_eight_member_room_passes_with_default_limits() {
    let dir = temp_dir("ht06-big");
    let (handle, control) = start_public_with(&dir, |_| {}).await;
    let mut room = room_of(handle.addr(), 8).await;

    let play = serde_json::to_value(common::play_start(1, 20_000)).expect("json");
    let frame = json!({"type": "relay", "data": play}).to_string();
    assert!((400_000..=1_000_000).contains(&frame.len()), "about 500 KB, got {}", frame.len());
    room.host.send(Message::Text(frame)).await.expect("send play_start");
    for guest in room.guests.iter_mut() {
        let got = next_json(guest).await;
        assert_eq!(got["type"], "peer", "{got}");
        assert_eq!(got["data"]["play_id"], 1);
        assert_eq!(got["data"]["total_notes"], 20_000);
    }
    // The sender was not closed: a small relay still reaches the guests.
    assert!(relay_outcome(&mut room.host, &mut room.guests[0], relay_frame(100)).await);

    let text = flushed_log(&control, &dir);
    assert!(!text.contains("\"event\":\"limit\""), "the play_start was limited:\n{text}");
    handle.shutdown().await;
    clean(&dir);
}

// ----- H-T7: the arguments of 17.3, through the built binary ----------------------------------

/// A `bms-battle relay --public` child process, killed through its handle when dropped.
struct RelayProcess {
    child: Child,
    addr: SocketAddr,
}

impl Drop for RelayProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts `relay --public` with `extra` arguments on a free port and waits until it listens.
fn spawn_relay(dir: &Path, extra: &[&str]) -> RelayProcess {
    let port = common::tunnel::free_port();
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().expect("addr");
    let mut args = vec![
        "relay".to_string(),
        "--public".to_string(),
        "--bind".to_string(),
        addr.to_string(),
        "--data-dir".to_string(),
        dir.to_string_lossy().into_owned(),
    ];
    args.extend(extra.iter().map(|s| s.to_string()));
    let child = Command::new(BIN)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn bms-battle");
    let mut process = RelayProcess { child, addr };
    let deadline = Instant::now() + LONG;
    loop {
        if StdTcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            return process;
        }
        if let Some(status) = process.child.try_wait().expect("try_wait") {
            panic!("the relay exited early with {status} ({args:?})");
        }
        assert!(Instant::now() < deadline, "the relay did not listen on {addr}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Runs the binary with `args`, which must make it refuse to start; returns its standard error.
/// The child is killed if it does not exit in time.
fn refused_start(args: &[&str]) -> String {
    let mut child = Command::new(BIN)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn bms-battle");
    let deadline = Instant::now() + LONG;
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            let mut text = String::new();
            if let Some(mut err) = child.stderr.take() {
                let _ = err.read_to_string(&mut text);
            }
            assert!(!status.success(), "{args:?} must not start, it exited with {status}");
            return text;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{args:?} did not refuse to start within {LONG:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// H-T7: `--max-conns 1` refuses the second connection with `server_full`.
#[tokio::test]
async fn ht07_max_conns_takes_effect_through_the_binary() {
    let dir = temp_dir("ht07-conns");
    let process = spawn_relay(&dir, &["--max-conns", "1"]);
    let mut a = ws(process.addr, "/room").await;
    assert_eq!(ask(&mut a, json!({"type": "info"})).await["type"], "info");
    let mut b = ws(process.addr, "/room").await;
    assert_eq!(next_json(&mut b).await, json!({"type": "error", "code": "server_full"}));
    drop(process);
    clean(&dir);
}

/// H-T7: `--max-rooms 1` lets one room exist; the next `create` gets `server_full`.
#[tokio::test]
async fn ht07_max_rooms_takes_effect_through_the_binary() {
    let dir = temp_dir("ht07-rooms");
    let process = spawn_relay(&dir, &["--max-rooms", "1"]);
    let mut a = ws(process.addr, "/room").await;
    let create = json!({"type": "create", "protocol": 1, "name": "a"});
    assert_eq!(ask(&mut a, create.clone()).await["type"], "created");
    let mut b = ws(process.addr, "/room").await;
    assert_eq!(ask(&mut b, create).await, json!({"type": "error", "code": "server_full"}));
    drop(process);
    clean(&dir);
}

/// H-T7: `--max-out-kib-per-sec 1` holds 30 KiB, so a 40,000-byte frame is refused with
/// `rate_limited`; without the argument the same frame is answered.
#[tokio::test]
async fn ht07_max_out_kib_per_sec_takes_effect_through_the_binary() {
    let limited_dir = temp_dir("ht07-out-limited");
    let limited = spawn_relay(&limited_dir, &["--max-out-kib-per-sec", "1"]);
    let mut a = ws(limited.addr, "/room").await;
    assert_eq!(
        ask_raw(&mut a, info_frame(40_000)).await,
        json!({"type": "error", "code": "rate_limited"})
    );
    drop(limited);

    let default_dir = temp_dir("ht07-out-default");
    let default = spawn_relay(&default_dir, &[]);
    let mut b = ws(default.addr, "/room").await;
    assert_eq!(ask_raw(&mut b, info_frame(40_000)).await["type"], "info");
    drop(default);
    clean(&limited_dir);
    clean(&default_dir);
}

/// H-T7: 0, numbers that are not decimal, overflow, and the arguments without `--public` are
/// start-up errors that name the argument.
#[test]
fn ht07_bad_limit_arguments_are_start_up_errors() {
    let dir = temp_dir("ht07-bad");
    let data = dir.to_string_lossy().into_owned();
    let cases: Vec<(Vec<&str>, &str)> = vec![
        (vec!["relay", "--public", "--data-dir", &data, "--max-conns", "0"], "--max-conns"),
        (vec!["relay", "--public", "--data-dir", &data, "--max-conns", "many"], "--max-conns"),
        (vec!["relay", "--public", "--data-dir", &data, "--max-rooms", "0"], "--max-rooms"),
        (vec!["relay", "--public", "--data-dir", &data, "--max-rooms", "-3"], "--max-rooms"),
        (
            vec!["relay", "--public", "--data-dir", &data, "--max-out-kib-per-sec", "0"],
            "--max-out-kib-per-sec",
        ),
        (
            vec!["relay", "--public", "--data-dir", &data, "--max-out-kib-per-sec", "1.5"],
            "--max-out-kib-per-sec",
        ),
        (
            vec![
                "relay",
                "--public",
                "--data-dir",
                &data,
                "--max-out-kib-per-sec",
                "18446744073709551615",
            ],
            "--max-out-kib-per-sec",
        ),
        (vec!["relay", "--max-conns", "5"], "--max-conns"),
        (vec!["relay", "--max-rooms", "5"], "--max-rooms"),
        (vec!["relay", "--max-out-kib-per-sec", "5"], "--max-out-kib-per-sec"),
    ];
    for (args, flag) in cases {
        let err = refused_start(&args);
        assert!(err.contains(flag), "{args:?}: the error must name {flag}, got:\n{err}");
    }
    clean(&dir);
}

// ----- H-T8, H-T9: /admin behind the tunnel and reports pull over ws:// (17.4) ----------------

/// H-T8: with `--admin-local-only`, `/admin` is 404 to a request that carries the client-IP
/// header (even with the right password). Without the header the password works as before.
#[tokio::test]
async fn ht08_admin_local_only_hides_admin_from_requests_with_the_header() {
    let dir = temp_dir("ht08");
    let mut cfg = PublicConfig::new(dir.clone());
    cfg.admin_token = Some(TOKEN.to_string());
    cfg.client_ip_header = Some("cf-connecting-ip".to_string());
    cfg.admin_local_only = true;
    let (handle, _) =
        relay::start_public("127.0.0.1:0".parse().expect("addr"), RelayConfig::default(), cfg)
            .await
            .expect("start public relay");
    let addr = handle.addr();

    let via_tunnel = [("cf-connecting-ip", "203.0.113.7")];
    let err = connect_with(addr, "/admin", &via_tunnel).await.expect_err("404 through the tunnel");
    assert_eq!(refused_status(&err), Some(404));

    // Without the header (the Pi's own address, as through the SSH forward), the password works.
    let stats = admin_ask(addr, json!({"type": "stats"})).await;
    assert_eq!(stats["type"], "stats", "{stats}");
    handle.shutdown().await;
    clean(&dir);
}

/// Logs in to `/admin` without any header and sends `request` after the password.
async fn admin_ask(addr: SocketAddr, request: Value) -> Value {
    let mut admin = connect_with(addr, "/admin", &[]).await.expect("admin upgrade");
    admin
        .send(Message::Text(json!({"type": "auth", "token": TOKEN}).to_string()))
        .await
        .expect("auth");
    admin.send(Message::Text(request.to_string())).await.expect("request");
    next_json(&mut admin).await
}

/// H-T8: `--admin-local-only` without `--client-ip-header` is a start-up error, both in the
/// library and in the binary (where `--admin-local-only` also needs `--public`).
#[tokio::test]
async fn ht08_admin_local_only_needs_client_ip_header() {
    let dir = temp_dir("ht08-need");
    let mut cfg = PublicConfig::new(dir.clone());
    cfg.admin_local_only = true;
    let started =
        relay::start_public("127.0.0.1:0".parse().expect("addr"), RelayConfig::default(), cfg)
            .await;
    assert!(started.is_err(), "the relay must not start without a header name");

    let data = dir.to_string_lossy().into_owned();
    let err = refused_start(&["relay", "--public", "--data-dir", &data, "--admin-local-only"]);
    assert!(err.contains("--client-ip-header"), "{err}");
    let err = refused_start(&["relay", "--admin-local-only"]);
    assert!(err.contains("--public"), "{err}");
    clean(&dir);
}

/// H-T9: `reports pull` takes a `ws://` address and stores the report; the connection of the
/// pull carries no client-IP header, as through the SSH forward.
#[tokio::test]
async fn ht09_reports_pull_takes_a_ws_address() {
    let data = temp_dir("ht09-data");
    let mut cfg = PublicConfig::new(data.clone());
    cfg.admin_token = Some(TOKEN.to_string());
    cfg.client_ip_header = Some("cf-connecting-ip".to_string());
    cfg.admin_local_only = true;
    let (handle, _) =
        relay::start_public("127.0.0.1:0".parse().expect("addr"), RelayConfig::default(), cfg)
            .await
            .expect("start public relay");
    let addr = handle.addr();

    let mut r = ws(addr, "/report").await;
    let frame = json!({
        "type": "report",
        "client": {"app": "bmz-battle", "build": 1},
        "report": {"schema": 1, "kind": "session", "session": "9f2c41d07a3be865", "tool": {"build": 1},
                   "rounds": [{"checks": ["aborted"]}]},
    });
    let saved = ask(&mut r, frame).await;
    assert_eq!(saved["type"], "saved", "{saved}");

    let token_dir = temp_dir("ht09-token");
    let token_file = token_dir.join("admin-token.txt");
    std::fs::write(&token_file, format!("{}{TOKEN}\r\n", '\u{feff}')).expect("token file");
    let out = temp_dir("ht09-out");
    let stats = pull(&PullOptions {
        server: format!("ws://{addr}/admin"),
        token_file,
        out: out.clone(),
        relay_log_days: 3,
    })
    .await
    .expect("pull over ws://");
    assert_eq!(stats.reports, 1, "the stored report is pulled");
    assert!(out.join("index.jsonl").is_file(), "the index is written");

    handle.shutdown().await;
    for dir in [data, token_dir, out] {
        clean(&dir);
    }
}

// ----- H-T10: the relays that keep no limits --------------------------------------------------

/// The checks of H-T10 on a relay started by `start`: 12 connections from one address (the public
/// relay allows 8), 12 rooms (the public relay allows 10 creates in 10 minutes), and 6 MB of
/// relayed frames (more than the 4 MiB of a public connection). Every frame is delivered.
async fn unlimited_relay_checks(addr: SocketAddr) {
    let mut hosts = Vec::new();
    for i in 0..12 {
        let mut host = ws(addr, "/room").await;
        let create = json!({"type": "create", "protocol": 1, "name": format!("h{i}")});
        assert_eq!(ask(&mut host, create).await["type"], "created", "room {i}");
        hosts.push(host);
    }
    let mut room = room_of(addr, 2).await;
    for _ in 0..6 {
        assert!(
            relay_outcome(&mut room.host, &mut room.guests[0], relay_frame(1_000_000)).await,
            "a 1 MB relay must not be refused"
        );
    }
}

/// H-T10: the plain relay (`relay`, no `--public`) has none of the limits.
#[tokio::test]
async fn ht10_plain_relay_has_no_public_limits() {
    let handle = relay::start("127.0.0.1:0".parse().expect("addr")).await.expect("start");
    unlimited_relay_checks(handle.addr()).await;
    handle.shutdown().await;
}

/// H-T10: the embedded relay (started by the app, `start_controlled`) has none of the limits.
#[tokio::test]
async fn ht10_embedded_relay_has_no_public_limits() {
    let (handle, _) =
        relay::start_controlled("127.0.0.1:0".parse().expect("addr"), RelayConfig::default())
            .await
            .expect("start");
    unlimited_relay_checks(handle.addr()).await;
    handle.shutdown().await;
}
