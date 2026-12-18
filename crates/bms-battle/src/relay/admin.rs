//! `/admin`: read-only access for the developer (docs/battle-public-relay.md 9.1).

use super::intake::valid_id;
use super::public::PublicState;
use super::{Shared, first_text_frame, next_text_frame};
use crate::timeutil;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Largest piece of a relay log in one answer.
pub const RELAY_LOG_CHUNK: usize = 512 * 1024;
const LIST_MAX: usize = 500;
const IDLE: Duration = Duration::from_secs(300);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const FRAME_MAX_BYTES: usize = 64 * 1024;

/// Compares without a timing difference that depends on the length or the content: both sides
/// are hashed first, then the digests are compared byte by byte without an early exit.
fn token_matches(given: &str, expected: &str) -> bool {
    let a = Sha256::digest(given.as_bytes());
    let b = Sha256::digest(expected.as_bytes());
    a.iter().zip(b.iter()).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub(super) async fn handler(
    State(shared): State<Arc<Shared>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(public) = shared.public.clone().filter(|p| p.admin_enabled) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if public.admin_hidden(&headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if headers.contains_key(ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let ip = public.client_key(&headers, peer);
    ws.max_message_size(FRAME_MAX_BYTES)
        .max_frame_size(FRAME_MAX_BYTES)
        .on_upgrade(move |socket| connection(socket, shared, public, ip))
}

async fn send(socket: &mut WebSocket, value: &Value) -> bool {
    matches!(
        tokio::time::timeout(WRITE_TIMEOUT, socket.send(Message::Text(value.to_string()))).await,
        Ok(Ok(()))
    )
}

fn error(code: &str) -> Value {
    json!({ "type": "error", "code": code })
}

async fn connection(
    mut socket: WebSocket,
    shared: Arc<Shared>,
    public: Arc<PublicState>,
    ip: String,
) {
    if authenticate(&mut socket, &public, &ip).await {
        while let Some(text) = next_text_frame(&mut socket, IDLE).await {
            let reply = answer(&shared, &public, &ip, &text);
            if !send(&mut socket, &reply).await {
                break;
            }
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), socket.close()).await;
}

async fn authenticate(socket: &mut WebSocket, public: &PublicState, ip: &str) -> bool {
    let now = Instant::now();
    let Some(expected) = public.cfg.admin_token.as_deref() else { return false };
    let first = first_text_frame(socket, public.cfg.first_frame_timeout).await;
    // A banned address is refused whatever it sends; it is answered like a wrong password.
    let given = first
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(|v| v.get("type").and_then(Value::as_str) == Some("auth"))
        .and_then(|v| v.get("token").and_then(Value::as_str).map(str::to_string));
    let banned = public.limiter.admin_banned(ip, now);
    let matches = given.as_deref().is_some_and(|given| token_matches(given, expected));
    if banned || !matches {
        if !banned {
            public.limiter.admin_failed(ip, now);
        }
        public.oplog.admin(ip, "auth", if banned { "banned" } else { "unauthorized" });
        let _ = send(socket, &error("unauthorized")).await;
        return false;
    }
    public.oplog.admin(ip, "auth", "ok");
    true
}

fn answer(shared: &Shared, public: &PublicState, ip: &str, text: &str) -> Value {
    let Ok(request) = serde_json::from_str::<Value>(text) else {
        return error("bad_request");
    };
    let action = request.get("type").and_then(Value::as_str).unwrap_or("").to_string();
    let reply = match action.as_str() {
        "list" => {
            let after = request.get("after").and_then(Value::as_str);
            let limit = request
                .get("limit")
                .and_then(Value::as_u64)
                .map_or(LIST_MAX, |n| (n as usize).clamp(1, LIST_MAX));
            let (items, more) = public.store.list(after, limit);
            json!({ "type": "list", "items": items, "more": more })
        }
        "get" => {
            let id = request.get("id").and_then(Value::as_str).unwrap_or("");
            match valid_id(id).then(|| public.store.get(id)).flatten() {
                Some(item) => json!({ "type": "report", "item": item }),
                None => error("not_found"),
            }
        }
        "relay_log" => relay_log(public, &request),
        "stats" => json!({
            "type": "stats",
            "connections": public.limiter.connections(),
            "rooms": shared.lock().rooms.len(),
            "reports_bytes": public.store.bytes(),
            "uptime_secs": public.started.elapsed().as_secs(),
        }),
        _ => error("bad_request"),
    };
    let result = reply.get("code").and_then(Value::as_str).unwrap_or("ok");
    public.oplog.admin(ip, &action.chars().take(16).collect::<String>(), result);
    reply
}

fn relay_log(public: &PublicState, request: &Value) -> Value {
    // What is still waiting to be written is part of the answer.
    public.oplog.flush();
    let date = request.get("date").and_then(Value::as_str).unwrap_or("");
    if timeutil::parse_date(date).is_none() {
        return error("bad_request");
    }
    let offset = request.get("offset").and_then(Value::as_u64).unwrap_or(0);
    let path = public.cfg.data_dir.join("relay").join(format!("relay-{date}.jsonl"));
    let Ok(mut file) = std::fs::File::open(path) else { return error("not_found") };
    let len = file.metadata().map_or(0, |m| m.len());
    if offset > len || file.seek(SeekFrom::Start(offset)).is_err() {
        return error("bad_request");
    }
    let mut buf = Vec::new();
    if file.take(RELAY_LOG_CHUNK as u64).read_to_end(&mut buf).is_err() {
        return error("not_found");
    }
    // End on a line boundary so a multi-byte character is never cut.
    if offset + (buf.len() as u64) < len
        && let Some(end) = buf.iter().rposition(|b| *b == b'\n')
    {
        buf.truncate(end + 1);
    }
    let next = offset + buf.len() as u64;
    json!({
        "type": "relay_log",
        "date": date,
        "offset": offset,
        "data": String::from_utf8_lossy(&buf),
        "next": (next < len).then_some(next),
    })
}
