//! `/link` WebSocket endpoint: one BMZ connection, the newest wins (docs/battle.md 6.2).

use crate::server::{AppState, CoreMsg};
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use bms_battle_proto::LinkEvent;
use futures_util::{SinkExt, StreamExt};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::mpsc;

/// Largest accepted link frame (a `play_start` with 200 000 notes is about 6 MB).
pub const MAX_LINK_MESSAGE_BYTES: usize = 12 * 1024 * 1024;
const OUT_QUEUE: usize = 1024;
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// `GET /link`: connections that carry an `Origin` header (browsers) are refused with 403.
pub(crate) async fn handler(
    State(app): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if headers.contains_key(ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.max_message_size(MAX_LINK_MESSAGE_BYTES)
        .max_frame_size(MAX_LINK_MESSAGE_BYTES)
        .on_upgrade(move |socket| run(app, socket))
}

async fn run(app: AppState, socket: WebSocket) {
    let id = app.next_link_id.fetch_add(1, Ordering::Relaxed) + 1;
    let (out_tx, mut out_rx) = mpsc::channel::<String>(OUT_QUEUE);
    if app.core.send(CoreMsg::LinkAttach { id, tx: out_tx }).await.is_err() {
        return;
    }
    let (mut sink, mut stream) = socket.split();
    let mut shutdown = app.shutdown.clone();
    loop {
        tokio::select! {
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => match serde_json::from_str::<LinkEvent>(&text) {
                        Ok(event) => {
                            if app.core.send(CoreMsg::LinkEvent { id, event }).await.is_err() {
                                break;
                            }
                        }
                        Err(err) => {
                            tracing::debug!("ignoring malformed link message: {err}");
                            let _ = app.core.send(CoreMsg::LinkBad { id }).await;
                        }
                    },
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
            outgoing = out_rx.recv() => {
                match outgoing {
                    Some(text) => {
                        let sent = tokio::time::timeout(WRITE_TIMEOUT, sink.send(Message::Text(text)))
                            .await;
                        if !matches!(sent, Ok(Ok(()))) {
                            break;
                        }
                    }
                    // Replaced by a newer connection (or refused): close this one.
                    None => break,
                }
            }
            _ = shutdown.changed() => break,
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), sink.close()).await;
    let _ = app.core.send(CoreMsg::LinkDetach { id }).await;
}
