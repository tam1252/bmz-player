//! B1 to B6 of docs/battle-arena.md section 18: arena rooms of the relay (section 11).
//! Replies are compared as raw JSON, so the shape of the old 2-player messages is checked as
//! it goes over the wire (no key of an arena field may appear), not only through the enum.
//! Every test starts its own relay on port 0; the public relay also gets a temporary folder.

use bms_battle::ServerHandle;
use bms_battle::relay::{self, PublicConfig, PublicControl, RelayConfig};
use bms_battle_proto::{PROTOCOL, error_code};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const WAIT: Duration = Duration::from_secs(5);
const QUIET: Duration = Duration::from_millis(150);

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;
/// The members of a room in join order: (seat, socket).
type Seats = Vec<(u64, Ws)>;

async fn connect(addr: SocketAddr) -> Ws {
    let url = format!("ws://{addr}/room");
    let (ws, _) = timeout(WAIT, connect_async(url))
        .await
        .expect("connect timed out")
        .expect("connect to relay");
    ws
}

async fn send(ws: &mut Ws, request: Value) {
    timeout(WAIT, ws.send(Message::Text(request.to_string())))
        .await
        .expect("send timed out")
        .expect("send to relay");
}

/// The next reply on this socket as raw JSON (ping/pong frames are skipped).
async fn recv(ws: &mut Ws) -> Value {
    loop {
        let frame = timeout(WAIT, ws.next())
            .await
            .expect("no relay reply within 5 s")
            .expect("relay closed the socket")
            .expect("socket error");
        match frame {
            Message::Text(text) => {
                return serde_json::from_str(&text)
                    .unwrap_or_else(|e| panic!("bad relay frame {text}: {e}"));
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

/// Asserts that no reply arrives on this socket within `QUIET`.
async fn assert_quiet(ws: &mut Ws) {
    if let Ok(Some(Ok(frame))) = timeout(QUIET, ws.next()).await {
        if matches!(frame, Message::Ping(_) | Message::Pong(_)) {
            return;
        }
        panic!("expected no message, got {frame:?}");
    }
}

fn socket(seats: &mut Seats, seat: u64) -> &mut Ws {
    let entry = seats
        .iter_mut()
        .find(|(s, _)| *s == seat)
        .unwrap_or_else(|| panic!("no member in seat {seat}"));
    &mut entry.1
}

fn remove_seat(seats: &mut Seats, seat: u64) -> Ws {
    let index = seats.iter().position(|(s, _)| *s == seat).expect("member of the seat");
    seats.remove(index).1
}

/// Every member except `except` gets exactly `expected` next.
async fn expect_all_but(seats: &mut Seats, except: Option<u64>, expected: Value) {
    for (seat, ws) in seats.iter_mut() {
        if Some(*seat) == except {
            continue;
        }
        assert_eq!(recv(ws).await, expected, "reply of seat {seat}");
    }
}

/// The members of `quiet` get nothing within `QUIET`.
async fn assert_quiet_seats(seats: &mut Seats, quiet: &[u64]) {
    for (_, ws) in seats.iter_mut().filter(|(s, _)| quiet.contains(s)) {
        assert_quiet(ws).await;
    }
}

/// The keys of a JSON object, sorted: the shape of a reply.
fn keys(value: &Value) -> Vec<String> {
    let mut keys: Vec<String> = value.as_object().expect("object").keys().cloned().collect();
    keys.sort();
    keys
}

fn room_code(created: &Value) -> String {
    created["room"].as_str().expect("room code").to_string()
}

fn member_ids(joined: &Value) -> Vec<u64> {
    joined["members"]
        .as_array()
        .expect("members")
        .iter()
        .map(|m| m["id"].as_u64().expect("member id"))
        .collect()
}

async fn create_room(ws: &mut Ws, name: &str, capacity: Option<u64>) -> Value {
    let mut request = json!({"type": "create", "protocol": PROTOCOL, "name": name});
    if let Some(capacity) = capacity {
        request["capacity"] = json!(capacity);
    }
    send(ws, request).await;
    recv(ws).await
}

/// Joins as an arena client (`arena: true`) and returns the reply.
async fn join_arena(ws: &mut Ws, room: &str, name: &str) -> Value {
    send(
        ws,
        json!({"type": "join", "protocol": PROTOCOL, "room": room, "name": name, "arena": true}),
    )
    .await;
    recv(ws).await
}

/// Connects a new client, joins it to the arena room in `seat`, and checks that every member
/// already there is told `member_joined` with that seat. Returns the `joined` reply.
async fn join_seat(
    addr: SocketAddr,
    seats: &mut Seats,
    room: &str,
    name: &str,
    seat: u64,
) -> Value {
    let mut ws = connect(addr).await;
    let joined = join_arena(&mut ws, room, name).await;
    assert_eq!(joined["type"], "joined", "join of {name}: {joined}");
    assert_eq!(joined["you"], seat, "seat given to {name}");
    for (_, member) in seats.iter_mut() {
        assert_eq!(
            recv(member).await,
            json!({"type": "member_joined", "id": seat, "name": name}),
            "member_joined for seat {seat}"
        );
    }
    seats.push((seat, ws));
    joined
}

/// An arena room of `capacity` with its first `count` members: the host in seat 1, the guests
/// in seats 2 and up.
async fn room_with(addr: SocketAddr, capacity: u64, count: u64) -> (Seats, String) {
    let mut host = connect(addr).await;
    let created = create_room(&mut host, "host", Some(capacity)).await;
    assert_eq!(created["type"], "created", "create: {created}");
    let room = room_code(&created);
    let mut seats: Seats = vec![(1, host)];
    for seat in 2..=count {
        join_seat(addr, &mut seats, &room, &format!("g{seat}"), seat).await;
    }
    (seats, room)
}

async fn start_relay() -> ServerHandle {
    relay::start("127.0.0.1:0".parse().expect("addr")).await.expect("start relay")
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bmz-arena-{name}-{}-{:x}",
        std::process::id(),
        bms_battle::random_u64()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn clean(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

fn config(dir: &Path) -> PublicConfig {
    PublicConfig::new(dir.to_path_buf())
}

async fn start_public(dir: &Path) -> (ServerHandle, PublicControl) {
    relay::start_public("127.0.0.1:0".parse().expect("addr"), RelayConfig::default(), config(dir))
        .await
        .expect("start public relay")
}

/// Status and body of a plain GET (no WebSocket upgrade). The blocking I/O runs on another
/// thread so that the relay keeps serving on this runtime.
async fn http_get(addr: SocketAddr, path: &'static str) -> (u16, String) {
    tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(addr).expect("tcp connect");
        stream.set_read_timeout(Some(WAIT)).expect("timeout");
        write!(stream, "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .expect("write request");
        let mut text = String::new();
        stream.read_to_string(&mut text).expect("read response");
        let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
        (status, body)
    })
    .await
    .expect("join")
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

fn has_arena(info: &Value) -> bool {
    info["features"].as_array().is_some_and(|f| f.contains(&json!("arena")))
}

// ----- B1 -------------------------------------------------------------------------------------

/// B1: a room of capacity 4 takes four members (seats 1 to 4, the smallest free each time), and
/// the fifth join gets `room_full` without anyone in the room hearing of it.
#[tokio::test]
async fn b1_capacity_4_takes_four_members_and_refuses_the_fifth() {
    let relay = start_relay().await;
    let addr = relay.addr();
    let mut host = connect(addr).await;
    let created = create_room(&mut host, "host", Some(4)).await;
    assert_eq!(created["capacity"], 4);
    assert_eq!(created["you"], 1, "the creator is seat 1");
    let room = room_code(&created);
    let mut seats: Seats = vec![(1, host)];

    for seat in 2..=4 {
        let joined = join_seat(addr, &mut seats, &room, &format!("g{seat}"), seat).await;
        assert_eq!(joined["capacity"], 4);
        let before: Vec<u64> = (1..seat).collect();
        assert_eq!(member_ids(&joined), before, "members listed for seat {seat}");
    }

    let mut fifth = connect(addr).await;
    assert_eq!(
        join_arena(&mut fifth, &room, "g5").await,
        json!({"type": "error", "code": error_code::ROOM_FULL})
    );
    assert_quiet_seats(&mut seats, &[1, 2, 3, 4]).await;
    relay.shutdown().await;
}

// ----- B2 -------------------------------------------------------------------------------------

/// B2: `relay` without `to` reaches everyone but the sender, and `peer` carries the sender's seat.
#[tokio::test]
async fn b2_relay_without_to_reaches_everyone_but_the_sender() {
    let relay = start_relay().await;
    let (mut seats, _) = room_with(relay.addr(), 4, 4).await;

    send(socket(&mut seats, 1), json!({"type": "relay", "data": {"hello": 1}})).await;
    expect_all_but(&mut seats, Some(1), json!({"type": "peer", "data": {"hello": 1}, "from": 1}))
        .await;
    assert_quiet_seats(&mut seats, &[1]).await;

    // Another sender: `from` is its seat (3), not the creator's.
    send(socket(&mut seats, 3), json!({"type": "relay", "data": [1, "two"]})).await;
    expect_all_but(&mut seats, Some(3), json!({"type": "peer", "data": [1, "two"], "from": 3}))
        .await;
    assert_quiet_seats(&mut seats, &[3]).await;
    relay.shutdown().await;
}

/// B2: `relay` with `to` reaches only that seat.
#[tokio::test]
async fn b2_relay_with_to_reaches_only_that_seat() {
    let relay = start_relay().await;
    let (mut seats, _) = room_with(relay.addr(), 4, 4).await;

    send(socket(&mut seats, 2), json!({"type": "relay", "to": 3, "data": {"only": 3}})).await;
    assert_eq!(
        recv(socket(&mut seats, 3)).await,
        json!({"type": "peer", "data": {"only": 3}, "from": 2})
    );
    assert_quiet_seats(&mut seats, &[1, 2, 4]).await;
    relay.shutdown().await;
}

/// B2: `to` of an absent seat is dropped; the room keeps working afterwards.
#[tokio::test]
async fn b2_relay_to_an_absent_seat_is_dropped() {
    let relay = start_relay().await;
    // Capacity 4 with three members: seat 4 is empty.
    let (mut seats, _) = room_with(relay.addr(), 4, 3).await;

    send(socket(&mut seats, 1), json!({"type": "relay", "to": 4, "data": {"lost": true}})).await;
    assert_quiet_seats(&mut seats, &[1, 2, 3]).await;

    send(socket(&mut seats, 1), json!({"type": "relay", "data": {"after": true}})).await;
    expect_all_but(
        &mut seats,
        Some(1),
        json!({"type": "peer", "data": {"after": true}, "from": 1}),
    )
    .await;
    relay.shutdown().await;
}

// ----- B3 -------------------------------------------------------------------------------------

/// B3: a member that leaves sends `member_left` with its seat to everyone remaining.
#[tokio::test]
async fn b3_leave_sends_member_left_to_everyone_remaining() {
    let relay = start_relay().await;
    let (mut seats, _) = room_with(relay.addr(), 4, 3).await;

    send(socket(&mut seats, 2), json!({"type": "leave"})).await;
    expect_all_but(&mut seats, Some(2), json!({"type": "member_left", "id": 2})).await;
    assert_quiet_seats(&mut seats, &[2]).await;
    relay.shutdown().await;
}

/// B3: a dropped connection (no `leave`, no close frame) also sends `member_left` to everyone
/// remaining.
#[tokio::test]
async fn b3_disconnect_sends_member_left_to_everyone_remaining() {
    let relay = start_relay().await;
    let (mut seats, _) = room_with(relay.addr(), 4, 3).await;

    drop(remove_seat(&mut seats, 3));
    expect_all_but(&mut seats, None, json!({"type": "member_left", "id": 3})).await;
    relay.shutdown().await;
}

/// B3: the seat of a member that left (or dropped) is used by the next joiner.
#[tokio::test]
async fn b3_freed_seat_is_reused_by_the_next_joiner() {
    let relay = start_relay().await;
    let addr = relay.addr();
    let (mut seats, room) = room_with(addr, 4, 4).await;

    // Seat 2 leaves: the next joiner takes seat 2, not 5 (there is no seat 5) nor 1.
    send(socket(&mut seats, 2), json!({"type": "leave"})).await;
    expect_all_but(&mut seats, Some(2), json!({"type": "member_left", "id": 2})).await;
    drop(remove_seat(&mut seats, 2));
    let joined = join_seat(addr, &mut seats, &room, "again", 2).await;
    assert_eq!(member_ids(&joined), vec![1, 3, 4]);

    // Seat 3 drops: the next joiner takes seat 3.
    drop(remove_seat(&mut seats, 3));
    expect_all_but(&mut seats, None, json!({"type": "member_left", "id": 3})).await;
    let joined = join_seat(addr, &mut seats, &room, "third", 3).await;
    assert_eq!(member_ids(&joined), vec![1, 2, 4]);
    relay.shutdown().await;
}

// ----- B4 -------------------------------------------------------------------------------------

/// B4: a client without `arena: true` (an old tool) is refused with `protocol_mismatch` by an
/// arena room, and the room does not change.
#[tokio::test]
async fn b4_arena_room_refuses_a_join_without_arena_flag() {
    let relay = start_relay().await;
    let addr = relay.addr();
    let (mut seats, room) = room_with(addr, 4, 1).await;

    let mut old = connect(addr).await;
    send(&mut old, json!({"type": "join", "protocol": PROTOCOL, "room": room, "name": "old"}))
        .await;
    assert_eq!(
        recv(&mut old).await,
        json!({"type": "error", "code": error_code::PROTOCOL_MISMATCH})
    );
    assert_quiet_seats(&mut seats, &[1]).await;

    // An arena client still gets in afterwards.
    join_seat(addr, &mut seats, &room, "new", 2).await;
    relay.shutdown().await;
}

/// B4: a join with `arena: true` into a room for two is the old 2-player shape in every reply:
/// `joined` has no `capacity`, `you`, `members`; `peer` has no `from`.
#[tokio::test]
async fn b4_two_player_room_takes_an_arena_join_with_the_old_shape() {
    let relay = start_relay().await;
    let addr = relay.addr();
    let mut host = connect(addr).await;
    let created = create_room(&mut host, "host", None).await;
    let room = room_code(&created);

    let mut guest = connect(addr).await;
    let joined = join_arena(&mut guest, &room, "guest").await;
    assert_eq!(joined, json!({"type": "joined", "room": room, "peer_name": "host"}));
    assert_eq!(keys(&joined), ["peer_name", "room", "type"]);
    assert_eq!(recv(&mut host).await, json!({"type": "peer_joined", "name": "guest"}));

    send(&mut host, json!({"type": "relay", "data": {"n": 1}})).await;
    assert_eq!(recv(&mut guest).await, json!({"type": "peer", "data": {"n": 1}}));

    send(&mut guest, json!({"type": "leave"})).await;
    assert_eq!(recv(&mut host).await, json!({"type": "peer_left"}));
    relay.shutdown().await;
}

// ----- B5 -------------------------------------------------------------------------------------

/// B5: `create` without `capacity`, or with 2, answers the old `created` shape (`type` and
/// `room` only), and the room is a room for two.
#[tokio::test]
async fn b5_create_without_capacity_or_with_two_has_the_old_shape() {
    let relay = start_relay().await;
    let addr = relay.addr();

    let mut a = connect(addr).await;
    let created = create_room(&mut a, "a", None).await;
    assert_eq!(created["type"], "created");
    assert_eq!(keys(&created), ["room", "type"]);

    let mut b = connect(addr).await;
    let created = create_room(&mut b, "b", Some(2)).await;
    assert_eq!(created["type"], "created");
    assert_eq!(keys(&created), ["room", "type"]);
    let room = room_code(&created);

    // The room for two takes a plain 2-player join: the old reply, the old peer message.
    let mut guest = connect(addr).await;
    let joined = join_arena(&mut guest, &room, "g").await;
    assert_eq!(keys(&joined), ["peer_name", "room", "type"]);
    assert_eq!(recv(&mut b).await, json!({"type": "peer_joined", "name": "g"}));
    relay.shutdown().await;
}

/// B5: a capacity of 1 or 9 is `bad_request`, and the connection stays usable.
#[tokio::test]
async fn b5_capacity_1_and_9_are_bad_request() {
    let relay = start_relay().await;
    let mut c = connect(relay.addr()).await;

    for capacity in [1_u64, 9] {
        assert_eq!(
            create_room(&mut c, "c", Some(capacity)).await,
            json!({"type": "error", "code": error_code::BAD_REQUEST}),
            "capacity {capacity}"
        );
    }
    let created = create_room(&mut c, "c", None).await;
    assert_eq!(keys(&created), ["room", "type"], "the connection still creates rooms");
    relay.shutdown().await;
}

// ----- B6 -------------------------------------------------------------------------------------

/// B6: the public relay says `"arena"` in `features` (both `info` and `/info`).
#[tokio::test]
async fn b6_info_has_the_arena_feature_on_the_public_relay() {
    let dir = temp_dir("b6-info");
    let (handle, _control) = start_public(&dir).await;
    let addr = handle.addr();

    let mut c = connect(addr).await;
    send(&mut c, json!({"type": "info"})).await;
    let info = recv(&mut c).await;
    assert_eq!(info["type"], "info");
    assert!(has_arena(&info), "info message: {info}");

    let (status, body) = http_get(addr, "/info").await;
    assert_eq!(status, 200);
    let info: Value = serde_json::from_str(&body).expect("info json");
    assert!(has_arena(&info), "/info: {info}");

    handle.shutdown().await;
    clean(&dir);
}

/// B6: the operations log has `capacity` on `create` and `join`, and `seat` on `join` and
/// `leave` of an arena room only.
#[tokio::test]
async fn b6_operations_log_has_capacity_and_seat_for_arena_rooms_only() {
    let dir = temp_dir("b6-log");
    let (handle, control) = start_public(&dir).await;
    let addr = handle.addr();

    // An arena room of 4: a guest takes seat 2 and leaves.
    let mut host = connect(addr).await;
    let created = create_room(&mut host, "host", Some(4)).await;
    let arena_room = room_code(&created);
    let mut guest = connect(addr).await;
    let joined = join_arena(&mut guest, &arena_room, "g").await;
    assert_eq!(joined["you"], 2);
    assert_eq!(recv(&mut host).await, json!({"type": "member_joined", "id": 2, "name": "g"}));
    send(&mut guest, json!({"type": "leave"})).await;
    assert_eq!(recv(&mut host).await, json!({"type": "member_left", "id": 2}));

    // A room for two: a guest joins with `arena: true` and leaves.
    let mut host2 = connect(addr).await;
    let created = create_room(&mut host2, "h2", None).await;
    let two_room = room_code(&created);
    let mut guest2 = connect(addr).await;
    let joined = join_arena(&mut guest2, &two_room, "g2").await;
    assert_eq!(joined["type"], "joined");
    assert_eq!(recv(&mut host2).await, json!({"type": "peer_joined", "name": "g2"}));
    send(&mut guest2, json!({"type": "leave"})).await;
    assert_eq!(recv(&mut host2).await, json!({"type": "peer_left"}));

    // Both leaves were answered, so their log lines are in the buffer: write it out now.
    control.flush_oplog();
    let events: Vec<Value> = relay_log_text(&dir)
        .lines()
        .map(|line| serde_json::from_str(line).expect("log line is JSON"))
        .collect();
    let find = |event: &str, room: &str| -> Value {
        events
            .iter()
            .find(|e| e["event"] == event && e["room"] == room)
            .cloned()
            .unwrap_or_else(|| panic!("no {event} line for room {room}"))
    };

    let create_arena = find("create", &arena_room);
    assert_eq!(create_arena["capacity"], 4);
    let join_arena_line = find("join", &arena_room);
    assert_eq!(join_arena_line["capacity"], 4);
    assert_eq!(join_arena_line["seat"], 2);
    let leave_arena = find("leave", &arena_room);
    assert_eq!(leave_arena["seat"], 2);

    let create_two = find("create", &two_room);
    assert_eq!(create_two["capacity"], 2);
    let join_two = find("join", &two_room);
    assert_eq!(join_two["capacity"], 2);
    assert!(join_two.get("seat").is_none(), "a room for two has no seat: {join_two}");
    let leave_two = find("leave", &two_room);
    assert!(leave_two.get("seat").is_none(), "a room for two has no seat: {leave_two}");

    handle.shutdown().await;
    clean(&dir);
}

/// B6a: a newcomer's first message is `joined`, even while a member relays to the room without a
/// pause (docs/battle-arena.md 11.3, 18). Fifty joins, each one racing the relays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b6a_joined_is_the_first_message_a_newcomer_gets_while_members_relay() {
    let relay = start_relay().await;
    let addr = relay.addr();
    let mut host = connect(addr).await;
    let created = create_room(&mut host, "host", Some(3)).await;
    let room = room_code(&created);
    let mut sender = connect(addr).await;
    let joined = join_arena(&mut sender, &room, "sender").await;
    assert_eq!(joined["type"], "joined", "{joined}");
    assert_eq!(recv(&mut host).await["type"], "member_joined");

    // The host and the sender only read (or send) from here on. The relay drops a member that
    // does not keep up (its queue of 1024 messages fills), and the seat it frees would go to the
    // next joiner. So the sender never gets more than RELAY_WINDOW messages ahead of the host's
    // reads: the relays are still sent without a pause, but the host stays a member.
    const RELAY_WINDOW: u64 = 256;
    let host_read = Arc::new(AtomicU64::new(0));
    let host_read_count = host_read.clone();
    let (host_tx, mut host_rx) = host.split();
    let host_drain = tokio::spawn(async move {
        let _keep_sink = host_tx;
        while host_rx.next().await.is_some() {
            host_read_count.fetch_add(1, Ordering::Relaxed);
        }
    });
    let (mut sender_tx, mut sender_rx) = sender.split();
    let sender_drain = tokio::spawn(async move { while sender_rx.next().await.is_some() {} });
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let relaying = tokio::spawn(async move {
        let mut sent = 0_u64;
        while !stop_flag.load(Ordering::Relaxed) {
            let text = json!({"type": "relay", "data": {"n": sent}}).to_string();
            if sender_tx.send(Message::Text(text)).await.is_err() {
                break;
            }
            sent += 1;
            tokio::task::yield_now().await;
            while sent.saturating_sub(host_read.load(Ordering::Relaxed)) > RELAY_WINDOW
                && !stop_flag.load(Ordering::Relaxed)
            {
                tokio::task::yield_now().await;
            }
        }
        sent
    });

    let mut accepted = 0_u32;
    let mut attempts = 0_u32;
    let mut joiner = connect(addr).await;
    while accepted < 50 {
        attempts += 1;
        assert!(attempts < 5000, "only {accepted} joins were accepted");
        let reply = join_arena(&mut joiner, &room, "joiner").await;
        if reply["type"] == "error" {
            // The room is full while the previous joiner is still leaving: try again on the same
            // socket (a refused join keeps the connection), so a loaded machine does not run out
            // of local ports.
            tokio::time::sleep(Duration::from_millis(5)).await;
            continue;
        }
        assert_eq!(reply["type"], "joined", "the first message of join {accepted}: {reply}");
        assert_eq!(reply["you"], 3, "the host must still be a member: {reply}");
        accepted += 1;
        drop(joiner);
        joiner = connect(addr).await;
    }

    stop.store(true, Ordering::Relaxed);
    let sent = relaying.await.expect("relaying task");
    assert!(sent > 0, "the sender relayed nothing during the joins");
    host_drain.abort();
    sender_drain.abort();
    relay.shutdown().await;
}
