//! A3 and A4 (relay): create / join / forward / leave, room_full, room_not_found,
//! protocol_mismatch, peer_left on abrupt disconnect, room code gone after both leave.
//! docs/battle.md 5.

use bms_battle::relay;
use bms_battle_proto::{PROTOCOL, RelayRequest, RelayResponse, error_code};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const WAIT: Duration = Duration::from_secs(5);

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn connect(addr: std::net::SocketAddr) -> Ws {
    let url = format!("ws://{addr}/room");
    let (ws, _) = timeout(WAIT, connect_async(url))
        .await
        .expect("connect timed out")
        .expect("connect to relay");
    ws
}

async fn send(ws: &mut Ws, request: &RelayRequest) {
    let text = serde_json::to_string(request).expect("serialize request");
    timeout(WAIT, ws.send(Message::Text(text)))
        .await
        .expect("send timed out")
        .expect("send to relay");
}

/// The next relay response on this socket (ping/pong frames are skipped).
async fn recv(ws: &mut Ws) -> RelayResponse {
    loop {
        let frame = timeout(WAIT, ws.next())
            .await
            .expect("no relay response within 5 s")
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

/// Asserts that no response arrives within `quiet` on this socket.
async fn assert_quiet(ws: &mut Ws, quiet: Duration) {
    if let Ok(Some(Ok(frame))) = timeout(quiet, ws.next()).await {
        if matches!(frame, Message::Ping(_) | Message::Pong(_)) {
            return;
        }
        panic!("expected no message, got {frame:?}");
    }
}

async fn create(ws: &mut Ws, name: &str) -> String {
    send(
        ws,
        &RelayRequest::Create {
            protocol: PROTOCOL,
            name: name.to_string(),
            capacity: None,
            client: None,
        },
    )
    .await;
    match recv(ws).await {
        RelayResponse::Created { room, .. } => room,
        other => panic!("expected created, got {other:?}"),
    }
}

async fn start_relay() -> bms_battle::ServerHandle {
    relay::start("127.0.0.1:0".parse().expect("addr")).await.expect("start relay")
}

#[tokio::test]
async fn create_join_forward_both_ways_and_leave() {
    let relay = start_relay().await;
    let addr = relay.addr();
    let mut alice = connect(addr).await;
    let mut bob = connect(addr).await;

    let room = create(&mut alice, "alice").await;
    assert_eq!(room.len(), 6, "room codes are 6 characters");
    assert!(room.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));

    send(
        &mut bob,
        &RelayRequest::Join {
            protocol: PROTOCOL,
            room: room.clone(),
            name: "bob".into(),
            arena: false,
            client: None,
        },
    )
    .await;
    assert_eq!(
        recv(&mut bob).await,
        RelayResponse::Joined {
            room: room.clone(),
            peer_name: "alice".to_string(),
            capacity: None,
            you: None,
            members: Vec::new(),
        }
    );
    assert_eq!(recv(&mut alice).await, RelayResponse::PeerJoined { name: "bob".to_string() });

    // alice -> bob
    send(&mut alice, &RelayRequest::Relay { data: json!({"type": "hello", "n": 1}), to: None })
        .await;
    assert_eq!(
        recv(&mut bob).await,
        RelayResponse::Peer { data: json!({"type": "hello", "n": 1}), from: None }
    );
    // bob -> alice, data is forwarded unchanged
    send(&mut bob, &RelayRequest::Relay { data: json!([1, "two", null, {"k": [3.5]}]), to: None })
        .await;
    assert_eq!(
        recv(&mut alice).await,
        RelayResponse::Peer { data: json!([1, "two", null, {"k": [3.5]}]), from: None }
    );
    // the sender does not get its own message back
    assert_quiet(&mut alice, Duration::from_millis(100)).await;

    // bob leaves: alice is told
    send(&mut bob, &RelayRequest::Leave).await;
    assert_eq!(recv(&mut alice).await, RelayResponse::PeerLeft);

    relay.shutdown().await;
}

#[tokio::test]
async fn third_client_gets_room_full() {
    let relay = start_relay().await;
    let addr = relay.addr();
    let mut host = connect(addr).await;
    let mut guest = connect(addr).await;
    let mut third = connect(addr).await;

    let room = create(&mut host, "host").await;
    send(
        &mut guest,
        &RelayRequest::Join {
            protocol: PROTOCOL,
            room: room.clone(),
            name: "g".into(),
            arena: false,
            client: None,
        },
    )
    .await;
    assert!(matches!(recv(&mut guest).await, RelayResponse::Joined { .. }));
    assert!(matches!(recv(&mut host).await, RelayResponse::PeerJoined { .. }));

    send(
        &mut third,
        &RelayRequest::Join {
            protocol: PROTOCOL,
            room: room.clone(),
            name: "x".into(),
            arena: false,
            client: None,
        },
    )
    .await;
    assert_eq!(
        recv(&mut third).await,
        RelayResponse::Error { code: error_code::ROOM_FULL.to_string() }
    );
    // The full room is unchanged: the host and guest still talk.
    send(&mut host, &RelayRequest::Relay { data: json!({"still": "here"}), to: None }).await;
    assert_eq!(
        recv(&mut guest).await,
        RelayResponse::Peer { data: json!({"still": "here"}), from: None }
    );
    assert_quiet(&mut third, Duration::from_millis(100)).await;

    relay.shutdown().await;
}

#[tokio::test]
async fn unknown_room_gets_room_not_found() {
    let relay = start_relay().await;
    let mut client = connect(relay.addr()).await;
    send(
        &mut client,
        &RelayRequest::Join {
            protocol: PROTOCOL,
            room: "ZZZZZZ".into(),
            name: "x".into(),
            arena: false,
            client: None,
        },
    )
    .await;
    assert_eq!(
        recv(&mut client).await,
        RelayResponse::Error { code: error_code::ROOM_NOT_FOUND.to_string() }
    );
    relay.shutdown().await;
}

#[tokio::test]
async fn protocol_mismatch_on_create_and_join() {
    let relay = start_relay().await;
    let mut client = connect(relay.addr()).await;

    send(
        &mut client,
        &RelayRequest::Create {
            protocol: PROTOCOL + 1,
            name: "a".into(),
            capacity: None,
            client: None,
        },
    )
    .await;
    assert_eq!(
        recv(&mut client).await,
        RelayResponse::Error { code: error_code::PROTOCOL_MISMATCH.to_string() }
    );

    // A room created by a correct client, then joined with the wrong protocol.
    let mut host = connect(relay.addr()).await;
    let room = create(&mut host, "host").await;
    send(
        &mut client,
        &RelayRequest::Join {
            protocol: 0,
            room: room.clone(),
            name: "a".into(),
            arena: false,
            client: None,
        },
    )
    .await;
    assert_eq!(
        recv(&mut client).await,
        RelayResponse::Error { code: error_code::PROTOCOL_MISMATCH.to_string() }
    );
    // The mismatched join did not enter the room.
    assert_quiet(&mut host, Duration::from_millis(100)).await;

    relay.shutdown().await;
}

#[tokio::test]
async fn abrupt_disconnect_sends_peer_left() {
    let relay = start_relay().await;
    let addr = relay.addr();
    let mut host = connect(addr).await;
    let mut guest = connect(addr).await;
    let room = create(&mut host, "host").await;
    send(
        &mut guest,
        &RelayRequest::Join {
            protocol: PROTOCOL,
            room,
            name: "g".into(),
            arena: false,
            client: None,
        },
    )
    .await;
    assert!(matches!(recv(&mut guest).await, RelayResponse::Joined { .. }));
    assert!(matches!(recv(&mut host).await, RelayResponse::PeerJoined { .. }));

    // Drop the socket without a close frame or `leave`.
    drop(guest);
    assert_eq!(recv(&mut host).await, RelayResponse::PeerLeft);

    relay.shutdown().await;
}

#[tokio::test]
async fn room_code_is_gone_after_both_leave() {
    let relay = start_relay().await;
    let addr = relay.addr();
    let mut host = connect(addr).await;
    let mut guest = connect(addr).await;
    let room = create(&mut host, "host").await;
    send(
        &mut guest,
        &RelayRequest::Join {
            protocol: PROTOCOL,
            room: room.clone(),
            name: "g".into(),
            arena: false,
            client: None,
        },
    )
    .await;
    assert!(matches!(recv(&mut guest).await, RelayResponse::Joined { .. }));
    assert!(matches!(recv(&mut host).await, RelayResponse::PeerJoined { .. }));

    // Both leave: one by an explicit `leave`, one by a dropped socket.
    send(&mut host, &RelayRequest::Leave).await;
    assert_eq!(recv(&mut guest).await, RelayResponse::PeerLeft);
    drop(guest);

    // The relay handles the dropped socket asynchronously, so poll (bounded) until the code is
    // gone. A Joined answer means the dropped guest still counts: drop the probe and retry.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let mut late = connect(addr).await;
        send(
            &mut late,
            &RelayRequest::Join {
                protocol: PROTOCOL,
                room: room.clone(),
                name: "late".into(),
                arena: false,
                client: None,
            },
        )
        .await;
        match recv(&mut late).await {
            RelayResponse::Error { code } if code == error_code::ROOM_NOT_FOUND => break,
            RelayResponse::Joined { .. } => {
                drop(late);
                assert!(std::time::Instant::now() < deadline, "room still open after 5 s");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            other => panic!("unexpected answer to join: {other:?}"),
        }
    }

    relay.shutdown().await;
}

#[tokio::test]
async fn leave_without_room_is_not_in_room() {
    let relay = start_relay().await;
    let mut client = connect(relay.addr()).await;
    send(&mut client, &RelayRequest::Leave).await;
    assert_eq!(
        recv(&mut client).await,
        RelayResponse::Error { code: error_code::NOT_IN_ROOM.to_string() }
    );
    relay.shutdown().await;
}
