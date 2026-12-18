//! P1 to P12 of docs/battle-public-relay.md section 13: the public relay server (`relay --public`).
//! Every test starts its own relay on port 0 with a temporary data folder. Where a condition
//! needs time to pass or a count to be reached, the limit or the interval is made small.

use bms_battle::ServerHandle;
use bms_battle::relay::{self, Clock, Limits, PublicConfig, PublicControl, RelayConfig};
use bms_battle::timeutil;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const WAIT: Duration = Duration::from_secs(5);
/// 32 characters: the shortest password that enables `/admin`.
const TOKEN: &str = "0123456789abcdefghijklmnopqrstuv";

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bmz-p-{name}-{}-{:x}",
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

async fn start(cfg: PublicConfig) -> (ServerHandle, PublicControl) {
    relay::start_public("127.0.0.1:0".parse().expect("addr"), RelayConfig::default(), cfg)
        .await
        .expect("start public relay")
}

fn config(dir: &Path) -> PublicConfig {
    PublicConfig::new(dir.to_path_buf())
}

/// A configuration whose limits were changed by `f`.
fn with_limits(dir: &Path, f: impl FnOnce(&mut Limits)) -> PublicConfig {
    let mut cfg = config(dir);
    f(&mut cfg.limits);
    cfg
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                files_under(&path, out);
            } else {
                out.push(path);
            }
        }
    }
}

/// The file `<id>.json` anywhere below `dir/reports`, parsed.
fn stored_report(dir: &Path, id: &str) -> Option<Value> {
    let mut files = Vec::new();
    files_under(&dir.join("reports"), &mut files);
    files
        .into_iter()
        .find(|p| p.file_name().is_some_and(|n| n == format!("{id}.json").as_str()))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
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

/// Sends one `/report` frame on a new connection (the server answers once and closes).
async fn send_report(addr: SocketAddr, report: Value) -> Value {
    let mut r = ws(addr, "/report").await;
    let frame =
        json!({"type": "report", "client": {"app": "bmz-battle", "build": 1}, "report": report});
    ask(&mut r, frame).await
}

fn session_report(session: &str) -> Value {
    json!({"schema": 1, "kind": "session", "session": session, "tool": {"build": 1},
           "rounds": [{"checks": ["aborted"]}]})
}

/// Logs in to `/admin` with `token` and sends `request`. A right password that is accepted gets
/// the answer to `request`; a refused login gets `unauthorized` (a right password is accepted
/// without a reply, so the answer to `request` comes first in that case).
async fn admin_ask(addr: SocketAddr, token: &str, request: Value) -> Value {
    let mut admin = connect_with(addr, "/admin", &[]).await.expect("admin upgrade");
    let auth = json!({"type": "auth", "token": token}).to_string();
    admin.send(Message::Text(auth)).await.expect("auth");
    // A refused connection is closed after its `unauthorized`; the send may then fail, which
    // does not matter: the `unauthorized` is already on its way.
    let _ = admin.send(Message::Text(request.to_string())).await;
    next_json(&mut admin).await
}

// ----- P1 -------------------------------------------------------------------------------------

/// P1: without `--public`, `/info`, `/report` and `/admin` are 404, and the room relay works as
/// before.
#[tokio::test]
async fn p01_plain_relay_has_no_public_endpoints() {
    let handle = relay::start("127.0.0.1:0".parse().expect("addr")).await.expect("start");
    let addr = handle.addr();
    assert_eq!(http_get(addr, "/health").await, (200, "ok".to_string()));
    assert_eq!(http_get(addr, "/info").await.0, 404, "/info must be 404 without --public");
    // The WebSocket paths answer 404 to an upgrade (a plain GET is refused earlier, with 400).
    for path in ["/report", "/admin"] {
        let err = connect_with(addr, path, &[]).await.expect_err("no upgrade without --public");
        assert_eq!(refused_status(&err), Some(404), "{path} must be 404 without --public");
    }
    let mut c = ws(addr, "/room").await;
    let created = ask(&mut c, json!({"type": "create", "protocol": 1, "name": "a"})).await;
    assert_eq!(created["type"], "created");
    // The public-only request is refused like any unknown request.
    let info = ask(&mut c, json!({"type": "info"})).await;
    assert_eq!(info, json!({"type": "error", "code": "bad_request"}));
    handle.shutdown().await;
}

// ----- P2 -------------------------------------------------------------------------------------

/// P2: `/info` and the `info` message carry the info file; a changed file is read again after
/// `reload_info`; a broken file keeps the previous content.
#[tokio::test]
async fn p02_info_follows_the_info_file_and_keeps_the_last_good_one() {
    let dir = temp_dir("p02");
    let info_path = dir.join("info.json");
    std::fs::write(
        &info_path,
        r#"{"min_build":2,"latest_build":3,"download_url":"https://example.com/dl","notice":"first"}"#,
    )
    .expect("info file");
    let mut cfg = config(&dir);
    cfg.info_file = Some(info_path.clone());
    let (handle, control) = start(cfg).await;
    let addr = handle.addr();

    let (status, body) = http_get(addr, "/info").await;
    assert_eq!(status, 200);
    let info: Value = serde_json::from_str(&body).expect("info json");
    assert_eq!(info["min_build"], 2);
    assert_eq!(info["latest_build"], 3);
    assert_eq!(info["notice"], "first");
    assert_eq!(info["download_url"], "https://example.com/dl");
    let mut c = ws(addr, "/room").await;
    assert_eq!(ask(&mut c, json!({"type": "info"})).await["min_build"], 2);

    std::fs::write(&info_path, r#"{"min_build":4,"latest_build":5,"notice":"second"}"#)
        .expect("rewrite");
    control.reload_info();
    let (_, body) = http_get(addr, "/info").await;
    let info: Value = serde_json::from_str(&body).expect("info json");
    assert_eq!(info["min_build"], 4, "the rewritten file is used after reload");
    assert_eq!(info["notice"], "second");

    std::fs::write(&info_path, "{ this is not json").expect("broken");
    control.reload_info();
    let (_, body) = http_get(addr, "/info").await;
    let info: Value = serde_json::from_str(&body).expect("info json");
    assert_eq!(info["min_build"], 4, "a broken file keeps the previous content");
    assert_eq!(info["notice"], "second");

    handle.shutdown().await;
    clean(&dir);
}

// ----- P3 -------------------------------------------------------------------------------------

/// P3: a `client.build` below `min_build` is refused by `create` and `join`; a request without
/// `client` is not refused.
#[tokio::test]
async fn p03_too_old_client_is_refused_and_a_missing_client_is_not() {
    let dir = temp_dir("p03");
    let info_path = dir.join("info.json");
    std::fs::write(&info_path, r#"{"min_build":5}"#).expect("info");
    let mut cfg = config(&dir);
    cfg.info_file = Some(info_path);
    let (handle, _) = start(cfg).await;
    let addr = handle.addr();
    let old = json!({"app": "bmz-battle", "build": 4});
    let new = json!({"app": "bmz-battle", "build": 5});

    let mut a = ws(addr, "/room").await;
    let refused =
        ask(&mut a, json!({"type": "create", "protocol": 1, "name": "a", "client": old})).await;
    assert_eq!(refused, json!({"type": "error", "code": "client_too_old"}));
    let created =
        ask(&mut a, json!({"type": "create", "protocol": 1, "name": "a", "client": new})).await;
    assert_eq!(created["type"], "created");
    let code = created["room"].as_str().expect("room").to_string();

    let mut b = ws(addr, "/room").await;
    let refused = ask(
        &mut b,
        json!({"type": "join", "protocol": 1, "room": code, "name": "b", "client": old}),
    )
    .await;
    assert_eq!(refused, json!({"type": "error", "code": "client_too_old"}));
    let joined =
        ask(&mut b, json!({"type": "join", "protocol": 1, "room": code, "name": "b"})).await;
    assert_eq!(joined["type"], "joined", "a join without client is accepted");

    let mut d = ws(addr, "/room").await;
    let created = ask(&mut d, json!({"type": "create", "protocol": 1, "name": "d"})).await;
    assert_eq!(created["type"], "created", "a create without client is accepted");
    let mut e = ws(addr, "/room").await;
    let refused =
        ask(&mut e, json!({"type": "create", "protocol": 1, "name": "e", "client": old})).await;
    assert_eq!(refused["code"], "client_too_old");

    handle.shutdown().await;
    clean(&dir);
}

// ----- P4 -------------------------------------------------------------------------------------

/// P4: at the simultaneous-connection limit of an address, the extra connection gets
/// `rate_limited` and is closed; the others keep working.
#[tokio::test]
async fn p04_conns_per_ip_refuses_the_extra_connection() {
    let dir = temp_dir("p04-conns");
    let (handle, _) = start(with_limits(&dir, |l| l.conns_per_ip = 2)).await;
    let addr = handle.addr();
    let mut a = ws(addr, "/room").await;
    let mut b = ws(addr, "/room").await;
    assert_eq!(ask(&mut a, json!({"type": "info"})).await["type"], "info");
    assert_eq!(ask(&mut b, json!({"type": "info"})).await["type"], "info");
    let mut c = ws(addr, "/room").await;
    assert_eq!(next_json(&mut c).await, json!({"type": "error", "code": "rate_limited"}));
    assert!(closed(&mut c).await, "the refused connection is closed");
    assert_eq!(ask(&mut a, json!({"type": "info"})).await["type"], "info");
    handle.shutdown().await;
    clean(&dir);
}

/// P4: more new connections than the window allows are refused with `rate_limited`.
#[tokio::test]
async fn p04_new_connections_per_window_are_limited() {
    let dir = temp_dir("p04-new");
    let (handle, _) = start(with_limits(&dir, |l| l.new_conns = 2)).await;
    let addr = handle.addr();
    let mut a = ws(addr, "/room").await;
    let mut b = ws(addr, "/room").await;
    assert_eq!(ask(&mut a, json!({"type": "info"})).await["type"], "info");
    assert_eq!(ask(&mut b, json!({"type": "info"})).await["type"], "info");
    let mut c = ws(addr, "/room").await;
    assert_eq!(next_json(&mut c).await, json!({"type": "error", "code": "rate_limited"}));
    assert!(closed(&mut c).await);
    handle.shutdown().await;
    clean(&dir);
}

/// P4: past the connection limit of the whole server, a new connection gets `server_full`.
#[tokio::test]
async fn p04_server_wide_connections_are_limited_with_server_full() {
    let dir = temp_dir("p04-total");
    let (handle, control) = start(with_limits(&dir, |l| l.max_conns = 2)).await;
    let addr = handle.addr();
    let mut a = ws(addr, "/room").await;
    let mut b = ws(addr, "/room").await;
    assert_eq!(ask(&mut a, json!({"type": "info"})).await["type"], "info");
    assert_eq!(ask(&mut b, json!({"type": "info"})).await["type"], "info");
    assert_eq!(control.connections(), 2);
    let mut c = ws(addr, "/room").await;
    assert_eq!(next_json(&mut c).await, json!({"type": "error", "code": "server_full"}));
    assert!(closed(&mut c).await);
    handle.shutdown().await;
    clean(&dir);
}

/// P4: room creations past the limit get `rate_limited`; the connection stays open.
#[tokio::test]
async fn p04_room_creations_are_limited_and_the_connection_stays() {
    let dir = temp_dir("p04-creates");
    let (handle, _) = start(with_limits(&dir, |l| l.creates = 2)).await;
    let addr = handle.addr();
    let mut a = ws(addr, "/room").await;
    assert_eq!(
        ask(&mut a, json!({"type": "create", "protocol": 1, "name": "a"})).await["type"],
        "created"
    );
    let mut b = ws(addr, "/room").await;
    assert_eq!(
        ask(&mut b, json!({"type": "create", "protocol": 1, "name": "b"})).await["type"],
        "created"
    );
    let mut c = ws(addr, "/room").await;
    assert_eq!(
        ask(&mut c, json!({"type": "create", "protocol": 1, "name": "c"})).await,
        json!({"type": "error", "code": "rate_limited"})
    );
    assert_eq!(ask(&mut c, json!({"type": "info"})).await["type"], "info", "the connection stays");
    handle.shutdown().await;
    clean(&dir);
}

/// P4: past the room limit of the server, `create` gets `server_full`; the connection stays.
#[tokio::test]
async fn p04_room_count_is_limited_with_server_full() {
    let dir = temp_dir("p04-rooms");
    let (handle, control) = start(with_limits(&dir, |l| l.max_rooms = 1)).await;
    let addr = handle.addr();
    let mut a = ws(addr, "/room").await;
    assert_eq!(
        ask(&mut a, json!({"type": "create", "protocol": 1, "name": "a"})).await["type"],
        "created"
    );
    let mut b = ws(addr, "/room").await;
    assert_eq!(
        ask(&mut b, json!({"type": "create", "protocol": 1, "name": "b"})).await,
        json!({"type": "error", "code": "server_full"})
    );
    assert_eq!(ask(&mut b, json!({"type": "info"})).await["type"], "info");
    assert_eq!(control.rooms(), 1);
    handle.shutdown().await;
    clean(&dir);
}

/// P4: frames past the count of the window close the connection with `rate_limited`.
#[tokio::test]
async fn p04_frames_per_window_close_the_connection() {
    let dir = temp_dir("p04-frames");
    let (handle, _) = start(with_limits(&dir, |l| {
        l.frames = 5;
        l.frames_window = Duration::from_secs(60);
    }))
    .await;
    let mut a = ws(handle.addr(), "/room").await;
    for _ in 0..5 {
        assert_eq!(ask(&mut a, json!({"type": "info"})).await["type"], "info");
    }
    assert_eq!(
        ask(&mut a, json!({"type": "info"})).await,
        json!({"type": "error", "code": "rate_limited"})
    );
    assert!(closed(&mut a).await);
    handle.shutdown().await;
    clean(&dir);
}

/// S9 (docs/battle.md 21.5): the default is 4000 frames per 10 seconds. A connection that sends
/// more than the old 600 is not cut; the 4001st frame is. (The window is made long here, so that
/// a slow machine cannot start a new one in the middle of the count.)
#[tokio::test]
async fn s9_frame_limit_is_4000_per_10_seconds_by_default() {
    assert_eq!(Limits::default().frames, 4000);
    assert_eq!(Limits::default().frames_window, Duration::from_secs(10));
    let dir = temp_dir("s9-frames");
    let (handle, _) =
        start(with_limits(&dir, |l| l.frames_window = Duration::from_secs(600))).await;
    let mut a = ws(handle.addr(), "/room").await;
    for sent in 1..=4000 {
        assert_eq!(
            ask(&mut a, json!({"type": "info"})).await["type"],
            "info",
            "frame {sent} must be served (the old limit was 600)"
        );
    }
    assert_eq!(
        ask(&mut a, json!({"type": "info"})).await,
        json!({"type": "error", "code": "rate_limited"})
    );
    assert!(closed(&mut a).await);
    handle.shutdown().await;
    clean(&dir);
}

/// P4: bytes past the limit of the window close the connection with `rate_limited`.
#[tokio::test]
async fn p04_bytes_per_window_close_the_connection() {
    let dir = temp_dir("p04-bytes");
    let (handle, _) = start(with_limits(&dir, |l| {
        l.out_conn_capacity = 500;
        l.frames_window = Duration::from_secs(60);
    }))
    .await;
    let mut a = ws(handle.addr(), "/room").await;
    let padded = json!({"type": "info", "pad": "x".repeat(600)});
    assert_eq!(ask(&mut a, padded).await, json!({"type": "error", "code": "rate_limited"}));
    assert!(closed(&mut a).await);
    handle.shutdown().await;
    clean(&dir);
}

/// P4: joins of rooms that do not exist are counted; past the limit the connection gets
/// `rate_limited` and is closed.
#[tokio::test]
async fn p04_bad_joins_per_window_close_the_connection() {
    let dir = temp_dir("p04-badjoin");
    let (handle, _) = start(with_limits(&dir, |l| l.bad_joins = 2)).await;
    let mut b = ws(handle.addr(), "/room").await;
    let bogus =
        |n: u32| json!({"type": "join", "protocol": 1, "room": format!("ZZZ{n:03}"), "name": "b"});
    assert_eq!(ask(&mut b, bogus(1)).await, json!({"type": "error", "code": "room_not_found"}));
    assert_eq!(ask(&mut b, bogus(2)).await, json!({"type": "error", "code": "room_not_found"}));
    assert_eq!(ask(&mut b, bogus(3)).await, json!({"type": "error", "code": "rate_limited"}));
    assert!(closed(&mut b).await);
    handle.shutdown().await;
    clean(&dir);
}

// ----- P5 -------------------------------------------------------------------------------------

/// P5: after joins of missing rooms exceed the limit, joins are refused for the ban time, even
/// a join of a room that exists.
#[tokio::test]
async fn p05_missing_room_joins_ban_every_join_for_a_while() {
    let dir = temp_dir("p05");
    let (handle, _) = start(with_limits(&dir, |l| l.bad_joins = 3)).await;
    let addr = handle.addr();
    let mut host = ws(addr, "/room").await;
    let created = ask(&mut host, json!({"type": "create", "protocol": 1, "name": "host"})).await;
    let code = created["room"].as_str().expect("room").to_string();

    let mut guesser = ws(addr, "/room").await;
    let bogus =
        |n: u32| json!({"type": "join", "protocol": 1, "room": format!("ZZZ{n:03}"), "name": "g"});
    for n in 1..=3 {
        assert_eq!(ask(&mut guesser, bogus(n)).await["code"], "room_not_found");
    }
    assert_eq!(ask(&mut guesser, bogus(4)).await["code"], "rate_limited");
    assert!(closed(&mut guesser).await);

    // A new connection of the same address is refused even with the right code.
    let mut friend = ws(addr, "/room").await;
    let refused =
        ask(&mut friend, json!({"type": "join", "protocol": 1, "room": code, "name": "f"})).await;
    assert_eq!(refused, json!({"type": "error", "code": "rate_limited"}));
    assert!(closed(&mut friend).await);
    handle.shutdown().await;
    clean(&dir);
}

// ----- P6 -------------------------------------------------------------------------------------

/// P6: a room with one member is removed after its time, and that member gets `room_expired`.
#[tokio::test]
async fn p06_lonely_room_expires_with_room_expired() {
    let dir = temp_dir("p06-lonely");
    let mut cfg = with_limits(&dir, |l| l.lonely_room = Duration::from_millis(300));
    cfg.sweep_interval = Duration::from_millis(50);
    let (handle, control) = start(cfg).await;
    let mut a = ws(handle.addr(), "/room").await;
    assert_eq!(
        ask(&mut a, json!({"type": "create", "protocol": 1, "name": "a"})).await["type"],
        "created"
    );
    assert_eq!(next_json(&mut a).await, json!({"type": "error", "code": "room_expired"}));
    assert_eq!(control.rooms(), 0, "the room is removed");
    handle.shutdown().await;
    clean(&dir);
}

/// P6: a room lives at most its lifetime; both members get `room_expired`.
#[tokio::test]
async fn p06_room_lifetime_expires_for_both_members() {
    let dir = temp_dir("p06-life");
    let mut cfg = with_limits(&dir, |l| l.room_lifetime = Duration::from_millis(400));
    cfg.sweep_interval = Duration::from_millis(50);
    let (handle, control) = start(cfg).await;
    let addr = handle.addr();
    let mut a = ws(addr, "/room").await;
    let created = ask(&mut a, json!({"type": "create", "protocol": 1, "name": "a"})).await;
    let code = created["room"].as_str().expect("room").to_string();
    let mut b = ws(addr, "/room").await;
    let joined =
        ask(&mut b, json!({"type": "join", "protocol": 1, "room": code, "name": "b"})).await;
    assert_eq!(joined["type"], "joined");
    assert_eq!(next_json(&mut a).await["type"], "peer_joined");
    assert_eq!(next_json(&mut a).await, json!({"type": "error", "code": "room_expired"}));
    assert_eq!(next_json(&mut b).await, json!({"type": "error", "code": "room_expired"}));
    assert_eq!(control.rooms(), 0);
    handle.shutdown().await;
    clean(&dir);
}

// ----- P7 -------------------------------------------------------------------------------------

/// P7: a WebSocket with an `Origin` header is refused with 403 on every path; without it the
/// room relay accepts.
#[tokio::test]
async fn p07_origin_header_is_refused_with_403() {
    let dir = temp_dir("p07");
    let mut cfg = config(&dir);
    cfg.admin_token = Some(TOKEN.to_string());
    let (handle, _) = start(cfg).await;
    let addr = handle.addr();
    for path in ["/room", "/report", "/admin"] {
        let err = connect_with(addr, path, &[("origin", "http://example.com")])
            .await
            .expect_err("Origin must be refused");
        assert_eq!(refused_status(&err), Some(403), "{path}");
    }
    assert!(connect_with(addr, "/room", &[]).await.is_ok(), "no Origin is accepted");
    handle.shutdown().await;
    clean(&dir);
}

// ----- P8 -------------------------------------------------------------------------------------

/// P8: with `--client-ip-header`, the limit counts each header value; a comma-separated value
/// counts by its last element; without the header the address of the connection counts.
#[tokio::test]
async fn p08_client_ip_header_is_counted_per_value_last_element_wins() {
    let dir = temp_dir("p08");
    let mut cfg = with_limits(&dir, |l| l.conns_per_ip = 1);
    cfg.client_ip_header = Some("x-client-ip".to_string());
    let (handle, _) = start(cfg).await;
    let addr = handle.addr();
    let header = |value: &'static str| [("x-client-ip", value)];

    let mut a = connect_with(addr, "/room", &header("10.0.0.1")).await.expect("a");
    assert_eq!(ask(&mut a, json!({"type": "info"})).await["type"], "info");
    let mut a2 = connect_with(addr, "/room", &header("10.0.0.1")).await.expect("a2");
    assert_eq!(next_json(&mut a2).await, json!({"type": "error", "code": "rate_limited"}));
    let mut b = connect_with(addr, "/room", &header("10.0.0.2")).await.expect("b");
    assert_eq!(
        ask(&mut b, json!({"type": "info"})).await["type"],
        "info",
        "another value has its own count"
    );
    // The last element of "192.0.2.9, 10.0.0.1" is 10.0.0.1, which is already in use.
    let mut c = connect_with(addr, "/room", &header("192.0.2.9, 10.0.0.1")).await.expect("c");
    assert_eq!(next_json(&mut c).await["code"], "rate_limited");
    // The last element of "10.0.0.1, 10.0.0.3" is 10.0.0.3, which is new.
    let mut d = connect_with(addr, "/room", &header("10.0.0.1, 10.0.0.3")).await.expect("d");
    assert_eq!(ask(&mut d, json!({"type": "info"})).await["type"], "info");
    // Without the header the count is the address of the connection (127.0.0.1), which is unused.
    let mut e = ws(addr, "/room").await;
    assert_eq!(ask(&mut e, json!({"type": "info"})).await["type"], "info");
    handle.shutdown().await;
    clean(&dir);
}

// ----- P9 -------------------------------------------------------------------------------------

/// P9: the operations log has the events of a room and of a limit, and no name, no relayed data
/// and no IP address (only the 16-digit hash).
#[tokio::test]
async fn p09_operations_log_has_events_but_no_names_data_or_addresses() {
    let dir = temp_dir("p09");
    let (handle, control) = start(with_limits(&dir, |l| l.creates = 1)).await;
    let addr = handle.addr();
    let client = json!({"app": "bmz-battle", "build": 1, "version": "0.5.3", "os": "windows"});
    let mut host = ws(addr, "/room").await;
    let created = ask(
        &mut host,
        json!({"type": "create", "protocol": 1, "name": "zxqopname", "client": client}),
    )
    .await;
    let code = created["room"].as_str().expect("room").to_string();
    let mut guest = ws(addr, "/room").await;
    let joined =
        ask(&mut guest, json!({"type": "join", "protocol": 1, "room": code, "name": "zxqpeer"}))
            .await;
    assert_eq!(joined["type"], "joined");
    assert_eq!(next_json(&mut host).await["type"], "peer_joined");
    host.send(Message::Text(
        json!({"type": "relay", "data": {"payload": "zxqpayload"}}).to_string(),
    ))
    .await
    .expect("relay");
    assert_eq!(next_json(&mut guest).await["data"]["payload"], "zxqpayload");
    // The second create from this address exceeds the limit of 1.
    let mut again = ws(addr, "/room").await;
    assert_eq!(
        ask(&mut again, json!({"type": "create", "protocol": 1, "name": "zxqagain"})).await["code"],
        "rate_limited"
    );
    drop(host);
    drop(guest);
    drop(again);

    let deadline = Instant::now() + Duration::from_secs(10);
    let text = loop {
        control.flush_oplog();
        let text = relay_log_text(&dir);
        if text.matches("\"event\":\"conn_close\"").count() >= 3 || Instant::now() > deadline {
            break text;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    for event in ["start", "conn_open", "create", "join", "leave", "conn_close", "limit"] {
        assert!(text.contains(&format!("\"event\":\"{event}\"")), "no {event} line in:\n{text}");
    }
    for forbidden in ["zxqopname", "zxqpeer", "zxqagain", "zxqpayload"] {
        assert!(!text.contains(forbidden), "{forbidden} is in the operations log:\n{text}");
    }
    let mut hashed = 0;
    for line in text.lines() {
        let value: Value = serde_json::from_str(line).expect("log line is JSON");
        // The `start` line names the address the relay listens on (4.5); no other line may hold
        // an address of a client.
        if value["event"] != "start" {
            assert!(!line.contains("127.0.0.1"), "a client address is in the log: {line}");
        }
        if let Some(ip) = value.get("ip").and_then(Value::as_str) {
            hashed += 1;
            assert!(
                ip.len() == 16 && ip.bytes().all(|b| b.is_ascii_hexdigit()),
                "ip must be the 16-digit hash, got {ip}"
            );
        }
    }
    assert!(hashed > 0, "lines with ip were written");
    handle.shutdown().await;
    clean(&dir);
}

// ----- P10 ------------------------------------------------------------------------------------

/// P10: a correct report gets a number and is stored and listed in `index.jsonl`; a wrong schema,
/// an unknown kind, too large reports and the hourly limit get their codes.
#[tokio::test]
async fn p10_report_intake_codes_and_storage() {
    let dir = temp_dir("p10");
    let (handle, _) = start(with_limits(&dir, |l| l.reports = 2)).await;
    let addr = handle.addr();

    let saved = send_report(addr, session_report("9f2c41d07a3be865")).await;
    assert_eq!(saved["type"], "saved");
    let id = saved["id"].as_str().expect("id").to_string();
    assert!(id.starts_with("R-") && id.len() == 10, "id {id}");
    let stored = stored_report(&dir, &id).expect("stored file");
    assert_eq!(stored["id"], id.as_str());
    assert_eq!(stored["report"]["session"], "9f2c41d07a3be865");
    let index = std::fs::read_to_string(dir.join("reports").join("index.jsonl")).expect("index");
    let line: Value = serde_json::from_str(index.lines().next().expect("a line")).expect("json");
    assert_eq!(line["id"], id.as_str());
    assert_eq!(line["checks"], json!(["aborted"]));
    assert_eq!(line["build"], 1);

    let wrong_schema = send_report(addr, json!({"schema": 2, "kind": "session"})).await;
    assert_eq!(wrong_schema["code"], "bad_request");
    let wrong_kind = send_report(addr, json!({"schema": 1, "kind": "other"})).await;
    assert_eq!(wrong_kind["code"], "bad_request");
    let too_big =
        send_report(addr, json!({"schema": 1, "kind": "session", "pad": "x".repeat(300 * 1024)}))
            .await;
    assert_eq!(too_big["code"], "too_large", "a session over 256 KiB");
    let manual_too_big =
        send_report(addr, json!({"schema": 1, "kind": "manual", "pad": "x".repeat(1100 * 1024)}))
            .await;
    assert_eq!(manual_too_big["code"], "too_large", "a manual report over 1 MiB");

    let second = send_report(addr, session_report("0000000000000001")).await;
    assert_eq!(second["type"], "saved");
    let third = send_report(addr, session_report("0000000000000002")).await;
    assert_eq!(third["code"], "rate_limited", "the hourly limit of 2 is exceeded");
    handle.shutdown().await;
    clean(&dir);
}

/// P10: when the storage limit cannot be met even after removing old folders, `storage_full`.
#[tokio::test]
async fn p10_storage_full_is_reported_when_nothing_fits() {
    let dir = temp_dir("p10-full");
    let mut cfg = config(&dir);
    cfg.reports_max_bytes = 100;
    let (handle, _) = start(cfg).await;
    let answer = send_report(handle.addr(), session_report("9f2c41d07a3be865")).await;
    assert_eq!(answer, json!({"type": "error", "code": "storage_full"}));
    handle.shutdown().await;
    clean(&dir);
}

// ----- P11 -----------------------------------------------------------------------------------

/// 2026-01-01T00:00:00Z in milliseconds.
const DAY0_MS: u64 = 1_767_225_600_000;
const DAY_MS: u64 = 86_400_000;

/// A clock the test moves by hand, and the `Clock` the relay takes.
fn controlled_clock(start_ms: u64) -> (Arc<AtomicU64>, Clock) {
    let now = Arc::new(AtomicU64::new(start_ms));
    let source = now.clone();
    (now, Arc::new(move || source.load(Ordering::SeqCst)))
}

/// P11: folders older than the retention days are removed, and their index lines with them.
#[tokio::test]
async fn p11_old_days_are_removed_with_their_index_lines() {
    let dir = temp_dir("p11-days");
    let (clock_ms, clock) = controlled_clock(DAY0_MS);
    let mut cfg = config(&dir);
    cfg.clock = clock;
    cfg.report_days = 90;
    let (handle, control) = start(cfg).await;
    let addr = handle.addr();
    let old_day = timeutil::date_string(DAY0_MS);
    assert_eq!(send_report(addr, session_report("0000000000000010")).await["type"], "saved");

    clock_ms.store(DAY0_MS + 91 * DAY_MS, Ordering::SeqCst);
    let recent_day = timeutil::date_string(DAY0_MS + 91 * DAY_MS);
    assert_eq!(send_report(addr, session_report("0000000000000011")).await["type"], "saved");
    control.run_maintenance();

    assert!(!dir.join("reports").join(&old_day).exists(), "the 91-day-old folder is removed");
    assert!(dir.join("reports").join(&recent_day).is_dir(), "the new folder stays");
    let index = std::fs::read_to_string(dir.join("reports").join("index.jsonl")).expect("index");
    assert!(!index.contains(&old_day), "the index lines of the removed day are dropped");
    assert!(index.contains(&recent_day));
    handle.shutdown().await;
    clean(&dir);
}

/// P11: past the size limit of `reports/`, the oldest day goes first and the total stays within
/// the limit (read through the stats of `/admin`).
#[tokio::test]
async fn p11_size_limit_removes_the_oldest_day_first() {
    let dir = temp_dir("p11-size");
    let (clock_ms, clock) = controlled_clock(DAY0_MS);
    let mut cfg = config(&dir);
    cfg.clock = clock;
    // A stored report is about 200 bytes and its index line about 190; a new report needs its
    // size plus 512 free. The limit is reached on the fifth day, so the oldest days go first.
    cfg.reports_max_bytes = 2000;
    cfg.admin_token = Some(TOKEN.to_string());
    let (handle, control) = start(cfg).await;
    let addr = handle.addr();
    let days: Vec<String> = (0..5).map(|d| timeutil::date_string(DAY0_MS + d * DAY_MS)).collect();
    for (n, day) in (0..5_u64).zip(&days) {
        clock_ms.store(DAY0_MS + n * DAY_MS, Ordering::SeqCst);
        let answer = send_report(addr, session_report(&format!("000000000000002{n}"))).await;
        assert_eq!(answer["type"], "saved", "report on {day}");
    }
    control.run_maintenance();
    let present: Vec<bool> = days.iter().map(|d| dir.join("reports").join(d).is_dir()).collect();
    assert!(present[4], "the newest day stays: {present:?}");
    assert!(present.contains(&false), "some old day was removed: {present:?}");
    // The days that are left are the newest ones: once a day is present, every later day is.
    assert!(present.windows(2).all(|w| !w[0] || w[1]), "the oldest days go first: {present:?}");
    let stats = admin_ask(addr, TOKEN, json!({"type": "stats"})).await;
    let bytes = stats["reports_bytes"].as_u64().expect("reports_bytes");
    assert!(bytes <= 2000, "reports/ is within its limit: {bytes} bytes");
    assert!(bytes > 0, "the newest report is still counted");
    handle.shutdown().await;
    clean(&dir);
}

// ----- P12 ------------------------------------------------------------------------------------

/// P12: without a password (or one shorter than 32 characters), `/admin` is 404.
#[tokio::test]
async fn p12_admin_is_404_without_a_long_enough_password() {
    for token in [None, Some("short-password")] {
        let dir = temp_dir("p12-404");
        let mut cfg = config(&dir);
        cfg.admin_token = token.map(str::to_string);
        let (handle, _) = start(cfg).await;
        let err = connect_with(handle.addr(), "/admin", &[]).await.expect_err("/admin is off");
        assert_eq!(refused_status(&err), Some(404));
        handle.shutdown().await;
        clean(&dir);
    }
}

/// P12: a wrong password gets `unauthorized`; the fifth failure locks the address out, and then
/// even the right password is refused. Before the fifth failure the right password works.
#[tokio::test]
async fn p12_admin_refuses_wrong_passwords_and_locks_out_after_five() {
    let dir = temp_dir("p12-lock");
    let mut cfg = config(&dir);
    cfg.admin_token = Some(TOKEN.to_string());
    let (handle, _) = start(cfg).await;
    let addr = handle.addr();
    let wrong = "w".repeat(32);
    let unauthorized = json!({"type": "error", "code": "unauthorized"});

    for _ in 0..4 {
        assert_eq!(admin_ask(addr, &wrong, json!({"type": "stats"})).await, unauthorized);
    }
    // Four failures so far: the right password still gets in.
    assert_eq!(admin_ask(addr, TOKEN, json!({"type": "stats"})).await["type"], "stats");
    // The fifth failure starts the lock-out.
    assert_eq!(admin_ask(addr, &wrong, json!({"type": "stats"})).await, unauthorized);
    // Locked out: the right password is refused too.
    assert_eq!(admin_ask(addr, TOKEN, json!({"type": "stats"})).await, unauthorized);
    handle.shutdown().await;
    clean(&dir);
}

/// P12: with the right password, `list`, `get`, `relay_log` and `stats` answer; an unknown id is
/// `not_found`.
#[tokio::test]
async fn p12_admin_answers_list_get_relay_log_and_stats() {
    let dir = temp_dir("p12-answers");
    let mut cfg = config(&dir);
    cfg.admin_token = Some(TOKEN.to_string());
    let (handle, _) = start(cfg).await;
    let addr = handle.addr();
    let saved = send_report(addr, session_report("9f2c41d07a3be865")).await;
    let id = saved["id"].as_str().expect("id").to_string();

    let list = admin_ask(addr, TOKEN, json!({"type": "list", "after": null, "limit": 500})).await;
    assert_eq!(list["items"][0]["id"], id.as_str());
    assert_eq!(list["more"], false);

    let got = admin_ask(addr, TOKEN, json!({"type": "get", "id": id})).await;
    assert_eq!(got["type"], "report");
    assert_eq!(got["item"]["report"]["session"], "9f2c41d07a3be865");

    let missing = admin_ask(addr, TOKEN, json!({"type": "get", "id": "R-AAAAAAAA"})).await;
    assert_eq!(missing, json!({"type": "error", "code": "not_found"}));

    let today = timeutil::date_string(timeutil::now_ms());
    let log =
        admin_ask(addr, TOKEN, json!({"type": "relay_log", "date": today, "offset": 0})).await;
    assert_eq!(log["type"], "relay_log");
    let data = log["data"].as_str().expect("data");
    assert!(data.contains("\"event\":\"start\""), "the operations log is returned: {data}");

    let stats = admin_ask(addr, TOKEN, json!({"type": "stats"})).await;
    assert_eq!(stats["type"], "stats");
    assert!(stats["connections"].as_u64().is_some());
    assert!(stats["reports_bytes"].as_u64().is_some_and(|n| n > 0));
    assert!(stats["uptime_secs"].as_u64().is_some());
    handle.shutdown().await;
    clean(&dir);
}
