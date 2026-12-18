//! Relay server: room management and forwarding only (docs/battle.md section 5).
//!
//! The relay keeps no battle state (no seeds, no clocks) so the same protocol can later move to
//! Cloudflare Workers.

mod admin;
mod info;
mod intake;
mod limits;
mod oplog;
mod public;

pub use intake::{MANUAL_MAX_BYTES, SESSION_MAX_BYTES};
pub use limits::Limits;
pub use oplog::{Clock, system_clock};
pub use public::PublicConfig;

use crate::ServerHandle;
use anyhow::Context;
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use bms_battle_proto::{
    ArenaMember, MAX_CAPACITY, MIN_CAPACITY, PROTOCOL, RelayRequest, RelayResponse, error_code,
};
use futures_util::{SinkExt, StreamExt};
use limits::{ConnBudget, Refusal};
use public::PublicState;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::Instant;

/// Frames up to this size are accepted.
pub const MAX_TEXT_BYTES: usize = 64 * 1024;
/// Frames carrying `relay.data` are accepted up to this size.
pub const MAX_RELAY_TEXT_BYTES: usize = 1024 * 1024;
const MAX_NAME_CHARS: usize = 24;
const MAX_ROOMS: usize = 10_000;
const ROOM_CODE_LEN: usize = 6;
/// No 0 O 1 I L.
const ROOM_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const OUT_QUEUE: usize = 1024;
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Timing of the idle check.
#[derive(Debug, Clone, Copy)]
pub struct RelayConfig {
    /// Idle time before a Ping is sent (default 30 s).
    pub ping_after: Duration,
    /// Time to wait for any frame after the Ping before closing (default 30 s).
    pub close_after: Duration,
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self { ping_after: Duration::from_secs(30), close_after: Duration::from_secs(30) }
    }
}

struct Member {
    conn: u64,
    /// 1..=capacity: the smallest number free when the member entered (docs/battle-arena.md 11.2).
    seat: u8,
    name: String,
    tx: mpsc::Sender<String>,
    kill: Arc<Notify>,
}

impl Member {
    fn send(&self, response: &RelayResponse) {
        match serde_json::to_string(response) {
            Ok(text) => {
                if self.tx.try_send(text).is_err() {
                    // Full queue (slow reader) or closed: drop the connection.
                    self.kill.notify_one();
                }
            }
            Err(err) => tracing::warn!("relay: cannot serialize response: {err}"),
        }
    }
}

struct Room {
    members: Vec<Member>,
    /// 2 for a room for two, 3..=8 for an arena room.
    capacity: u8,
    created: Instant,
    /// Since when the room has a single member (`None` while it has more).
    single_since: Option<Instant>,
}

impl Room {
    fn is_arena(&self) -> bool {
        self.capacity > bms_battle_proto::MIN_CAPACITY
    }

    /// The smallest seat number nobody uses.
    fn free_seat(&self) -> u8 {
        (1..=self.capacity).find(|seat| self.members.iter().all(|m| m.seat != *seat)).unwrap_or(0)
    }

    /// The seat to put in the operations log: only for arena rooms.
    fn logged_seat(&self, seat: u8) -> Option<u8> {
        self.is_arena().then_some(seat)
    }
}

#[derive(Default)]
struct Rooms {
    rooms: HashMap<String, Room>,
    next_conn: u64,
}

struct Shared {
    rooms: Mutex<Rooms>,
    config: RelayConfig,
    shutdown: watch::Receiver<bool>,
    /// Present only for `relay --public`.
    public: Option<Arc<PublicState>>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Rooms> {
        self.rooms.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Starts the relay on `bind` (port 0 allowed) with the default timings.
pub async fn start(bind: SocketAddr) -> anyhow::Result<ServerHandle> {
    start_with(bind, RelayConfig::default()).await
}

/// Starts the relay with explicit idle timings (used by tests).
pub async fn start_with(bind: SocketAddr, config: RelayConfig) -> anyhow::Result<ServerHandle> {
    start_controlled(bind, config).await.map(|(handle, _)| handle)
}

/// Lets the owner of an in-process relay reset it without stopping it.
#[derive(Clone)]
pub struct RelayControl {
    shared: Arc<Shared>,
}

impl RelayControl {
    /// Closes every connection (and so empties every room). The relay keeps listening.
    pub fn close_all_connections(&self) {
        let rooms = self.shared.lock();
        for member in rooms.rooms.values().flat_map(|room| &room.members) {
            member.kill.notify_one();
        }
    }
}

/// Like [`start_with`], also returning a [`RelayControl`].
pub async fn start_controlled(
    bind: SocketAddr,
    config: RelayConfig,
) -> anyhow::Result<(ServerHandle, RelayControl)> {
    let (handle, shared) = serve(bind, config, None).await?;
    Ok((handle, RelayControl { shared }))
}

/// Lets the owner of an in-process public relay run its maintenance by hand.
#[derive(Clone)]
pub struct PublicControl {
    shared: Arc<Shared>,
}

impl PublicControl {
    fn public(&self) -> &PublicState {
        // `PublicControl` is only created for a public relay.
        self.shared.public.as_deref().expect("public relay state")
    }

    /// Reads the info file now instead of waiting for the next interval.
    pub fn reload_info(&self) {
        self.public().reload_info();
    }

    /// Writes the waiting lines of the operations log now.
    pub fn flush_oplog(&self) {
        self.public().oplog.flush();
    }

    /// Removes old files and enforces the size limit now.
    pub fn run_maintenance(&self) {
        self.public().maintenance();
    }

    /// Rooms currently open.
    pub fn rooms(&self) -> usize {
        self.shared.lock().rooms.len()
    }

    /// Connections currently open.
    pub fn connections(&self) -> usize {
        self.public().limiter.connections()
    }
}

/// Starts a public relay (`relay --public`): limits, operations log, `/info`, `/report` and
/// (when the password is long enough) `/admin`.
pub async fn start_public(
    bind: SocketAddr,
    config: RelayConfig,
    public: PublicConfig,
) -> anyhow::Result<(ServerHandle, PublicControl)> {
    if public.admin_local_only && public.client_ip_header.is_none() {
        anyhow::bail!("--admin-local-only needs --client-ip-header");
    }
    let state = Arc::new(PublicState::new(public));
    let (handle, shared) = serve(bind, config, Some(state.clone())).await?;
    state.oplog.start(&handle.addr().to_string());
    state.maintenance();
    Ok((handle, PublicControl { shared }))
}

async fn serve(
    bind: SocketAddr,
    config: RelayConfig,
    public: Option<Arc<PublicState>>,
) -> anyhow::Result<(ServerHandle, Arc<Shared>)> {
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("cannot bind relay to {bind}"))?;
    let addr = listener.local_addr()?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let shared = Arc::new(Shared {
        rooms: Mutex::new(Rooms::default()),
        config,
        shutdown: shutdown_rx.clone(),
        public: public.clone(),
    });
    let router = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/room", get(room_handler))
        .route("/info", get(info_handler))
        .route("/report", get(intake::handler))
        .route("/admin", get(admin::handler))
        .with_state(shared.clone());
    let mut graceful = shutdown_rx.clone();
    let mut tasks = vec![tokio::spawn(async move {
        let serve =
            axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
                .tcp_nodelay(true)
                .with_graceful_shutdown(async move {
                    let _ = graceful.wait_for(|stop| *stop).await;
                });
        if let Err(err) = serve.await {
            tracing::warn!("relay server stopped: {err}");
        }
    })];
    if let Some(public) = public {
        tasks.push(tokio::spawn(background(shared.clone(), public, shutdown_rx)));
    }
    tracing::info!("relay listening on {addr}");
    Ok((ServerHandle::new(addr, shutdown_tx, tasks), shared))
}

/// Room time-outs, the info file and the clean-up of old files.
async fn background(
    shared: Arc<Shared>,
    public: Arc<PublicState>,
    mut stop: watch::Receiver<bool>,
) {
    let mut sweep = tokio::time::interval(public.cfg.sweep_interval);
    let mut reload = tokio::time::interval(public.cfg.info_reload_interval);
    let mut maintain = tokio::time::interval(public.cfg.maintenance_interval);
    let mut flush = tokio::time::interval(public.cfg.ops_flush_interval);
    for timer in [&mut sweep, &mut reload, &mut maintain, &mut flush] {
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        timer.tick().await;
    }
    loop {
        tokio::select! {
            _ = sweep.tick() => sweep_rooms(&shared, &public),
            _ = reload.tick() => public.reload_info(),
            _ = flush.tick() => public.oplog.flush(),
            _ = maintain.tick() => {
                let public = public.clone();
                let _ = tokio::task::spawn_blocking(move || public.maintenance()).await;
            }
            _ = stop.changed() => break,
        }
    }
    public.oplog.flush();
}

/// Removes rooms that were alone too long or lived too long (`room_expired`).
fn sweep_rooms(shared: &Shared, public: &PublicState) {
    let now = Instant::now();
    let limits = &public.cfg.limits;
    let mut rooms = shared.lock();
    let expired: Vec<String> = rooms
        .rooms
        .iter()
        .filter(|(_, room)| {
            now.saturating_duration_since(room.created) >= limits.room_lifetime
                || room
                    .single_since
                    .is_some_and(|since| now.saturating_duration_since(since) >= limits.lonely_room)
        })
        .map(|(code, _)| code.clone())
        .collect();
    for code in expired {
        if let Some(room) = rooms.rooms.remove(&code) {
            for member in &room.members {
                member.send(&RelayResponse::Error { code: error_code::ROOM_EXPIRED.to_string() });
                member.kill.notify_one();
                public.oplog.leave(member.conn, &code, "expired", room.logged_seat(member.seat));
            }
        }
    }
    drop(rooms);
    public.limiter.gc(now.into_std());
}

/// CLI entry: runs the relay until Ctrl-C.
pub async fn run(bind: &str) -> anyhow::Result<()> {
    let addr: SocketAddr =
        bind.parse().with_context(|| format!("invalid --bind address: {bind}"))?;
    let handle = start(addr).await?;
    tokio::signal::ctrl_c().await.context("cannot wait for Ctrl-C")?;
    handle.shutdown().await;
    Ok(())
}

/// CLI entry of `relay --public`: runs the public relay until Ctrl-C.
pub async fn run_public(
    bind: &str,
    config: RelayConfig,
    public: PublicConfig,
) -> anyhow::Result<()> {
    let addr: SocketAddr =
        bind.parse().with_context(|| format!("invalid --bind address: {bind}"))?;
    if public.admin_token.as_ref().is_none_or(|t| t.chars().count() < 32) {
        tracing::info!("no admin password of 32 characters or more: /admin is disabled");
    }
    let (handle, _) = start_public(addr, config, public).await?;
    tokio::signal::ctrl_c().await.context("cannot wait for Ctrl-C")?;
    handle.shutdown().await;
    Ok(())
}

/// The first text frame within `limit` (pings are skipped); `None` on timeout, close or error.
pub(crate) async fn first_text_frame(socket: &mut WebSocket, limit: Duration) -> Option<String> {
    next_text_frame(socket, limit).await
}

async fn next_text_frame(socket: &mut WebSocket, limit: Duration) -> Option<String> {
    let deadline = Instant::now() + limit;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => return Some(text),
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
            _ => return None,
        }
    }
}

async fn info_handler(State(shared): State<Arc<Shared>>) -> Response {
    let Some(public) = shared.public.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match serde_json::to_string(&public.info_doc().response()) {
        Ok(body) => ([(axum::http::header::CONTENT_TYPE, "application/json; charset=utf-8")], body)
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn room_handler(
    State(shared): State<Arc<Shared>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let ip = match shared.public.as_ref() {
        Some(public) => {
            if headers.contains_key(ORIGIN) {
                return StatusCode::FORBIDDEN.into_response();
            }
            Some(public.client_key(&headers, peer))
        }
        None => None,
    };
    ws.max_message_size(MAX_RELAY_TEXT_BYTES)
        .max_frame_size(MAX_RELAY_TEXT_BYTES)
        .on_upgrade(move |socket| connection(socket, shared, ip))
        .into_response()
}

struct Conn {
    id: u64,
    room: Option<String>,
    tx: mpsc::Sender<String>,
    kill: Arc<Notify>,
    /// The address key limits are counted for (public relay only).
    ip: Option<String>,
    /// Why the connection ends, for the operations log.
    reason: &'static str,
    /// Frame count and delivered-bytes bucket of the connection (public relay only).
    budget: Option<ConnBudget>,
}

impl Conn {
    fn send(&self, response: &RelayResponse) {
        if let Ok(text) = serde_json::to_string(response)
            && self.tx.try_send(text).is_err()
        {
            self.kill.notify_one();
        }
    }

    fn error(&self, code: &str) {
        self.send(&RelayResponse::Error { code: code.to_string() });
    }

    /// Queues `code` and ends the connection once it is written (`handle_text` returns false).
    fn error_and_close(&mut self, code: &str, reason: &'static str) -> bool {
        self.error(code);
        self.reason = reason;
        false
    }

    /// Charges `bytes` delivered because of a frame of this connection to the delivered-bytes
    /// buckets (docs/battle-public-relay.md 17.2): connection, address, server. When one is
    /// exceeded, `rate_limited` is queued for this connection only and false is returned.
    fn charge_out(&mut self, public: &PublicState, bytes: u64) -> bool {
        let now = Instant::now().into_std();
        let limits = &public.cfg.limits;
        let own_ok = self.budget.as_mut().is_none_or(|b| b.take_out(now, bytes, limits));
        let kind = if !own_ok {
            Some("out_conn")
        } else {
            self.ip.as_deref().and_then(|ip| public.limiter.charge_out(ip, now, bytes))
        };
        let Some(kind) = kind else { return true };
        if let Some(ip) = &self.ip {
            public.oplog.limit(ip, kind);
        }
        self.error_and_close(error_code::RATE_LIMITED, "rate_limited")
    }
}

async fn write_text(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    text: String,
) -> bool {
    matches!(tokio::time::timeout(WRITE_TIMEOUT, sink.send(Message::Text(text))).await, Ok(Ok(())))
}

async fn connection(socket: WebSocket, shared: Arc<Shared>, ip: Option<String>) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::channel::<String>(OUT_QUEUE);
    let kill = Arc::new(Notify::new());
    let id = {
        let mut rooms = shared.lock();
        rooms.next_conn += 1;
        rooms.next_conn
    };
    let opened = Instant::now();
    let public = shared.public.clone();
    if let (Some(public), Some(ip)) = (&public, &ip) {
        if let Err(refusal) = public.limiter.open_conn(ip, opened.into_std()) {
            let (code, kind) = match refusal {
                Refusal::Rate(kind) => (error_code::RATE_LIMITED, kind),
                Refusal::Full => (error_code::SERVER_FULL, "conns_total"),
            };
            public.oplog.limit(ip, kind);
            let text = serde_json::to_string(&RelayResponse::Error { code: code.to_string() })
                .unwrap_or_default();
            write_text(&mut sink, text).await;
            let _ = tokio::time::timeout(Duration::from_secs(1), sink.close()).await;
            return;
        }
        public.oplog.conn_open(id, ip);
    }
    let budget = public.as_ref().map(|p| ConnBudget::new(opened.into_std(), &p.cfg.limits));
    let mut conn = Conn { id, room: None, tx, kill: kill.clone(), ip, reason: "closed", budget };
    let mut shutdown = shared.shutdown.clone();
    let cfg = shared.config;
    let mut deadline = Instant::now() + cfg.ping_after;
    let mut pinged = false;
    let (mut frames_in, mut bytes_in) = (0_u64, 0_u64);

    loop {
        tokio::select! {
            incoming = stream.next() => {
                let Some(Ok(message)) = incoming else { break };
                deadline = Instant::now() + cfg.ping_after;
                pinged = false;
                let size = match &message {
                    Message::Text(text) => text.len(),
                    Message::Binary(data) | Message::Ping(data) | Message::Pong(data) => data.len(),
                    Message::Close(_) => 0,
                };
                frames_in += 1;
                bytes_in += size as u64;
                if let Some(public) = &public {
                    let within = conn.budget.as_mut().is_none_or(|b| {
                        b.take_frame(Instant::now().into_std(), &public.cfg.limits)
                    });
                    if !within {
                        if let Some(ip) = &conn.ip {
                            public.oplog.limit(ip, "frames");
                        }
                        conn.error_and_close(error_code::RATE_LIMITED, "rate_limited");
                        break;
                    }
                    // Text frames are charged in `handle_text`, which knows who gets them.
                    if !matches!(message, Message::Text(_)) && !conn.charge_out(public, size as u64)
                    {
                        break;
                    }
                }
                match message {
                    Message::Text(text) => {
                        if !handle_text(&mut conn, &shared, &text) {
                            break;
                        }
                    }
                    Message::Binary(_) => conn.error(error_code::BAD_REQUEST),
                    Message::Ping(_) | Message::Pong(_) => {}
                    Message::Close(_) => break,
                }
            }
            outgoing = rx.recv() => {
                let Some(text) = outgoing else { break };
                if !write_text(&mut sink, text).await {
                    break;
                }
            }
            _ = kill.notified() => {
                conn.reason = "kicked";
                break;
            }
            _ = tokio::time::sleep_until(deadline) => {
                if pinged {
                    tracing::debug!("relay: closing idle connection {id}");
                    conn.reason = "idle";
                    break;
                }
                pinged = true;
                deadline = Instant::now() + cfg.close_after;
                let sent = tokio::time::timeout(WRITE_TIMEOUT, sink.send(Message::Ping(Vec::new())))
                    .await;
                if !matches!(sent, Ok(Ok(()))) {
                    break;
                }
            }
            _ = shutdown.changed() => {
                conn.reason = "shutdown";
                break;
            }
        }
    }
    leave_room(&mut conn, &shared, "closed");
    // Messages queued just before the end (an `error` that closes the connection) still go out.
    let flush_until = Instant::now() + Duration::from_secs(2);
    while let Ok(text) = rx.try_recv() {
        let left = flush_until.saturating_duration_since(Instant::now());
        let sent = tokio::time::timeout(left, sink.send(Message::Text(text))).await;
        if !matches!(sent, Ok(Ok(()))) {
            break;
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), sink.close()).await;
    if let (Some(public), Some(ip)) = (&public, &conn.ip) {
        public.limiter.close_conn(ip, Instant::now().into_std());
        public.oplog.conn_close(
            conn.id,
            conn.reason,
            opened.elapsed().as_secs(),
            frames_in,
            bytes_in,
        );
    }
}

/// Returns false when the connection must be closed.
fn handle_text(conn: &mut Conn, shared: &Shared, text: &str) -> bool {
    if text.len() > MAX_RELAY_TEXT_BYTES {
        conn.reason = "bad_frame";
        return false;
    }
    let public = shared.public.as_deref();
    let request = match serde_json::from_str::<RelayRequest>(text) {
        Ok(request) => request,
        Err(_) => {
            if text.len() > MAX_TEXT_BYTES {
                conn.reason = "bad_frame";
                return false;
            }
            if let Some(public) = public
                && !conn.charge_out(public, text.len() as u64)
            {
                return false;
            }
            conn.error(error_code::BAD_REQUEST);
            return true;
        }
    };
    if text.len() > MAX_TEXT_BYTES && !matches!(request, RelayRequest::Relay { .. }) {
        conn.reason = "bad_frame";
        return false;
    }
    // Every frame but a `relay` into a room is charged by its size (17.2).
    if let Some(public) = public
        && !(matches!(request, RelayRequest::Relay { .. }) && conn.room.is_some())
        && !conn.charge_out(public, text.len() as u64)
    {
        return false;
    }
    match request {
        RelayRequest::Create { protocol, name, capacity, client } => {
            if protocol != PROTOCOL {
                conn.error(error_code::PROTOCOL_MISMATCH);
                return true;
            }
            let Some(name) = normalize_name(&name) else {
                conn.error(error_code::BAD_REQUEST);
                return true;
            };
            let capacity = capacity.unwrap_or(MIN_CAPACITY);
            if !(MIN_CAPACITY..=MAX_CAPACITY).contains(&capacity) {
                conn.error(error_code::BAD_REQUEST);
                return true;
            }
            if conn.room.is_some() {
                conn.error(error_code::BAD_REQUEST);
                return true;
            }
            if let Some(public) = public {
                if public.too_old(client.as_ref()) {
                    conn.error(error_code::CLIENT_TOO_OLD);
                    return true;
                }
                let ip = conn.ip.clone().unwrap_or_default();
                if public.limiter.server_full(Instant::now().into_std()) {
                    conn.error(error_code::SERVER_FULL);
                    return true;
                }
                if !public.limiter.allow_create(&ip, Instant::now().into_std()) {
                    public.oplog.limit(&ip, "creates");
                    conn.error(error_code::RATE_LIMITED);
                    return true;
                }
            }
            let max_rooms = public.map_or(MAX_ROOMS, |p| p.cfg.limits.max_rooms);
            let mut rooms = shared.lock();
            if rooms.rooms.len() >= max_rooms {
                drop(rooms);
                match public {
                    Some(public) => {
                        public.oplog.limit(conn.ip.as_deref().unwrap_or(""), "rooms");
                        conn.error(error_code::SERVER_FULL);
                    }
                    None => conn.error(error_code::BAD_REQUEST),
                }
                return true;
            }
            let code = loop {
                let code = generate_code();
                if !rooms.rooms.contains_key(&code) {
                    break code;
                }
            };
            let now = Instant::now();
            rooms.rooms.insert(
                code.clone(),
                Room {
                    members: vec![Member {
                        conn: conn.id,
                        seat: 1,
                        name,
                        tx: conn.tx.clone(),
                        kill: conn.kill.clone(),
                    }],
                    capacity,
                    created: now,
                    single_since: Some(now),
                },
            );
            drop(rooms);
            conn.room = Some(code.clone());
            if let Some(public) = public {
                public.oplog.create(conn.id, &code, client.as_ref(), capacity);
            }
            let arena = capacity > MIN_CAPACITY;
            conn.send(&RelayResponse::Created {
                room: code,
                capacity: arena.then_some(capacity),
                you: arena.then_some(1),
            });
        }
        RelayRequest::Join { protocol, room, name, arena, client } => {
            if protocol != PROTOCOL {
                conn.error(error_code::PROTOCOL_MISMATCH);
                return true;
            }
            let Some(name) = normalize_name(&name) else {
                conn.error(error_code::BAD_REQUEST);
                return true;
            };
            if conn.room.is_some() {
                conn.error(error_code::BAD_REQUEST);
                return true;
            }
            let code = room.trim().to_ascii_uppercase();
            let ip = conn.ip.clone().unwrap_or_default();
            if let Some(public) = public {
                if public.too_old(client.as_ref()) {
                    public.oplog.join(
                        conn.id,
                        &code,
                        client.as_ref(),
                        error_code::CLIENT_TOO_OLD,
                        None,
                        None,
                    );
                    conn.error(error_code::CLIENT_TOO_OLD);
                    return true;
                }
                if public.limiter.join_banned(&ip, Instant::now().into_std()) {
                    public.oplog.limit(&ip, "join_banned");
                    public.oplog.join(
                        conn.id,
                        &code,
                        client.as_ref(),
                        error_code::RATE_LIMITED,
                        None,
                        None,
                    );
                    return conn.error_and_close(error_code::RATE_LIMITED, "rate_limited");
                }
            }
            let mut rooms = shared.lock();
            let Some(entry) = rooms.rooms.get_mut(&code) else {
                drop(rooms);
                if let Some(public) = public {
                    if public.limiter.bad_join(&ip, Instant::now().into_std()) {
                        public.oplog.limit(&ip, "bad_joins");
                        public.oplog.join(
                            conn.id,
                            &code,
                            client.as_ref(),
                            error_code::RATE_LIMITED,
                            None,
                            None,
                        );
                        return conn.error_and_close(error_code::RATE_LIMITED, "rate_limited");
                    }
                    public.oplog.join(
                        conn.id,
                        &code,
                        client.as_ref(),
                        error_code::ROOM_NOT_FOUND,
                        None,
                        None,
                    );
                }
                conn.error(error_code::ROOM_NOT_FOUND);
                return true;
            };
            let capacity = entry.capacity;
            if entry.is_arena() && !arena {
                // A tool that does not know arena rooms cannot take part in one.
                drop(rooms);
                if let Some(public) = public {
                    public.oplog.join(
                        conn.id,
                        &code,
                        client.as_ref(),
                        error_code::PROTOCOL_MISMATCH,
                        Some(capacity),
                        None,
                    );
                }
                conn.error(error_code::PROTOCOL_MISMATCH);
                return true;
            }
            if entry.members.len() >= usize::from(capacity) {
                drop(rooms);
                if let Some(public) = public {
                    public.oplog.join(
                        conn.id,
                        &code,
                        client.as_ref(),
                        error_code::ROOM_FULL,
                        Some(capacity),
                        None,
                    );
                }
                conn.error(error_code::ROOM_FULL);
                return true;
            }
            let seat = entry.free_seat();
            let response = if entry.is_arena() {
                // Ascending by seat, not in the order of entry (docs/battle-arena.md 11.3).
                let mut members = entry
                    .members
                    .iter()
                    .map(|m| ArenaMember { id: m.seat, name: m.name.clone() })
                    .collect::<Vec<_>>();
                members.sort_by_key(|m| m.id);
                for peer in entry.members.iter() {
                    peer.send(&RelayResponse::MemberJoined { id: seat, name: name.clone() });
                }
                RelayResponse::Joined {
                    room: code.clone(),
                    peer_name: String::new(),
                    capacity: Some(capacity),
                    you: Some(seat),
                    members,
                }
            } else {
                let peer_name = entry.members.first().map(|m| m.name.clone()).unwrap_or_default();
                for peer in entry.members.iter() {
                    peer.send(&RelayResponse::PeerJoined { name: name.clone() });
                }
                RelayResponse::Joined {
                    room: code.clone(),
                    peer_name,
                    capacity: None,
                    you: None,
                    members: Vec::new(),
                }
            };
            let logged_seat = entry.logged_seat(seat);
            // `joined` goes into the joiner's queue before the joiner becomes a target of anyone
            // else's `relay` (docs/battle-arena.md 11.3). The lock is held until the member is
            // added, so no other connection can queue something first.
            conn.send(&response);
            entry.members.push(Member {
                conn: conn.id,
                seat,
                name,
                tx: conn.tx.clone(),
                kill: conn.kill.clone(),
            });
            entry.single_since = None;
            drop(rooms);
            conn.room = Some(code.clone());
            if let Some(public) = public {
                public.oplog.join(
                    conn.id,
                    &code,
                    client.as_ref(),
                    "ok",
                    Some(capacity),
                    logged_seat,
                );
            }
        }
        RelayRequest::Relay { data, to } => {
            let Some(code) = conn.room.clone() else {
                conn.error(error_code::NOT_IN_ROOM);
                return true;
            };
            let rooms = shared.lock();
            if let Some(entry) = rooms.rooms.get(&code) {
                if let Some(public) = public {
                    // Frame size times the members other than the sender (0 counts as 1).
                    let others = entry.members.iter().filter(|m| m.conn != conn.id).count().max(1);
                    if !conn.charge_out(public, text.len() as u64 * others as u64) {
                        return false;
                    }
                }
                if entry.is_arena() {
                    let from = entry.members.iter().find(|m| m.conn == conn.id).map(|m| m.seat);
                    let response = RelayResponse::Peer { data, from };
                    for peer in entry.members.iter().filter(|m| m.conn != conn.id) {
                        if to.is_none_or(|seat| u32::from(peer.seat) == seat) {
                            peer.send(&response);
                        }
                    }
                } else {
                    for peer in entry.members.iter().filter(|m| m.conn != conn.id) {
                        peer.send(&RelayResponse::Peer { data: data.clone(), from: None });
                    }
                }
            }
        }
        RelayRequest::Leave => {
            if conn.room.is_none() {
                conn.error(error_code::NOT_IN_ROOM);
            } else {
                leave_room(conn, shared, "leave");
            }
        }
        RelayRequest::Info => match public {
            Some(public) => conn.send(&public.info_doc().response()),
            None => conn.error(error_code::BAD_REQUEST),
        },
        RelayRequest::Unknown => conn.error(error_code::BAD_REQUEST),
    }
    true
}

fn leave_room(conn: &mut Conn, shared: &Shared, reason: &str) {
    let Some(code) = conn.room.take() else { return };
    let mut rooms = shared.lock();
    let Some(entry) = rooms.rooms.get_mut(&code) else { return };
    let seat = entry.members.iter().find(|m| m.conn == conn.id).map(|m| m.seat);
    let logged_seat = seat.and_then(|seat| entry.logged_seat(seat));
    entry.members.retain(|m| m.conn != conn.id);
    if let Some(public) = shared.public.as_deref() {
        public.oplog.leave(conn.id, &code, reason, logged_seat);
    }
    if entry.members.is_empty() {
        rooms.rooms.remove(&code);
    } else {
        entry.single_since = (entry.members.len() == 1).then(Instant::now);
        let response = match (entry.is_arena(), seat) {
            (true, Some(id)) => RelayResponse::MemberLeft { id },
            _ => RelayResponse::PeerLeft,
        };
        for peer in entry.members.iter() {
            peer.send(&response);
        }
    }
}

/// Trims and truncates to 24 characters; `None` when empty.
fn normalize_name(name: &str) -> Option<String> {
    let name = crate::truncate_chars(name.trim(), MAX_NAME_CHARS);
    let name = name.trim_end().to_string();
    (!name.is_empty()).then_some(name)
}

fn generate_code() -> String {
    random_chars(ROOM_CODE_LEN)
}

/// `len` characters of the room code alphabet.
fn random_chars(len: usize) -> String {
    let mut code = String::with_capacity(len);
    // Rejection sampling keeps the distribution uniform over the alphabet.
    let limit = 256 - (256 % ROOM_ALPHABET.len());
    while code.len() < len {
        let mut buf = [0_u8; 16];
        if getrandom::getrandom(&mut buf).is_err() {
            let a = crate::random_u64().to_le_bytes();
            let b = crate::random_u64().to_le_bytes();
            buf[..8].copy_from_slice(&a);
            buf[8..].copy_from_slice(&b);
        }
        for byte in buf {
            if usize::from(byte) < limit && code.len() < len {
                code.push(char::from(ROOM_ALPHABET[usize::from(byte) % ROOM_ALPHABET.len()]));
            }
        }
    }
    code
}
