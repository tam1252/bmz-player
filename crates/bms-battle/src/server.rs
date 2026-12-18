//! Local HTTP server (UI, overlay, link and UI WebSockets) and the relay client
//! (docs/battle.md 6.1, 6.2, 6.4).
//!
//! One `core` task owns the [`Session`]; the sockets only exchange messages with it.

use crate::config::Config;
use crate::embedded::{self, Embedded, EmbeddedSettings};
use crate::logging::LogHub;
use crate::public_relay::{self, ProbeResult};
use crate::reports::ReportsHub;
use crate::session::{
    Input, ManualAction, Output, ReportEvent, SeedFn, Session, SessionOptions, SessionParams,
    UiCommand, UiStream,
};
use crate::{ServerHandle, link};
use anyhow::Context;
use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ORIGIN};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use bms_battle_proto::{LinkEvent, PROTOCOL, RelayResponse};
use futures_util::{SinkExt, StreamExt};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite;

const CORE_QUEUE: usize = 1024;
const UI_BROADCAST: usize = 4096;
const UI_MAX_MESSAGE_BYTES: usize = 64 * 1024;
const RELAY_MAX_MESSAGE_BYTES: usize = 2 * 1024 * 1024;
const RELAY_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Default interval of the Ping sent to a relay.
const RELAY_PING_INTERVAL: Duration = Duration::from_secs(20);
/// `state` is pushed at most this often.
const STATE_INTERVAL: Duration = Duration::from_millis(50);
/// While a progress display runs, `state` is pushed at least this often.
const PROGRESS_REFRESH: Duration = Duration::from_secs(1);

/// Options of [`start_app`].
pub struct AppOptions {
    /// Local port (link and UI); `0` picks a free one.
    pub port: u16,
    pub config: Config,
    /// Where `set_config` persists the config; `None` keeps it in memory only.
    pub config_path: Option<PathBuf>,
    /// Open the UI in the default browser.
    pub open_browser: bool,
    pub session: SessionParams,
    /// Source of the seeds; `None` uses OS randomness.
    pub seed_source: Option<SeedFn>,
    /// Tunnel program (docs/battle.md 12.4); `None` looks for `cloudflared`. A stand-in for tests.
    pub tunnel_command: Option<PathBuf>,
    /// Arguments of the tunnel program; `None` uses the `cloudflared` ones. `{port}` is replaced
    /// by the embedded relay's port.
    pub tunnel_args: Option<Vec<String>>,
    /// How long to wait for the tunnel address (default 30 s).
    pub tunnel_timeout: Duration,
    /// Port of the embedded relay (default 39080); `0` picks a free one.
    pub embedded_relay_port: u16,
    /// Probe the tunnel address (WebSocket to `wss://<host>/room`) before announcing it
    /// (default true). Stand-in tunnel commands in tests must set this to false.
    pub tunnel_probe: bool,
    /// Wait after the tunnel URL appears before the first probe (default 6 s).
    pub tunnel_settle: Duration,
    /// Time allowed for settle + probing (default 90 s); `tunnel_timeout` only covers the time
    /// cloudflared needs to print its URL.
    pub tunnel_probe_timeout: Duration,
    /// Connection attempts for a relay given by an invite code (default 6).
    pub invite_retry_attempts: u32,
    /// Pause between those attempts (default 2 s).
    pub invite_retry_interval: Duration,
    /// Prepare the embedded relay and tunnel at startup when `config.prewarm` and the other
    /// conditions allow (docs/battle.md 12.9). Default false so that tests never start a real
    /// tunnel; the CLI sets it to true.
    pub prewarm: bool,
    /// A prepared endpoint older than this is probed once before a room is created on it
    /// (default 10 minutes).
    pub prewarm_recheck_after: Duration,
    /// Development: send ready at Confirm and next-round after a finished round by itself.
    pub auto_ready: bool,
    /// The public relays (docs/battle-public-relay.md 5.1). `AppOptions::new` fills in the ones
    /// built into this build (possibly none); tests and `--public-relay` replace them. An empty
    /// list switches the public relay and the reports off.
    pub public_relays: Vec<String>,
    /// Where `reports-pending/` and the saved report files go (the folder of the executable in
    /// the CLI). `None` keeps nothing on disk: a report is sent once from memory.
    pub app_dir: Option<PathBuf>,
    /// The tool's log (the file and the lines in memory); `None` gives reports no log.
    pub log_hub: Option<Arc<LogHub>>,
    /// Time allowed for one public relay (connecting and answering; default 5 s).
    pub public_attempt_timeout: Duration,
    /// Interval of the WebSocket Ping sent to a relay while connected (default 20 s).
    pub relay_ping_interval: Duration,
}

impl AppOptions {
    pub fn new(port: u16) -> Self {
        Self {
            port,
            config: Config::default(),
            config_path: None,
            open_browser: false,
            session: SessionParams::default(),
            seed_source: None,
            tunnel_command: None,
            tunnel_args: None,
            tunnel_timeout: embedded::DEFAULT_TUNNEL_TIMEOUT,
            embedded_relay_port: embedded::DEFAULT_PORT,
            tunnel_probe: true,
            tunnel_settle: embedded::DEFAULT_TUNNEL_SETTLE,
            tunnel_probe_timeout: embedded::DEFAULT_TUNNEL_PROBE_TIMEOUT,
            invite_retry_attempts: 6,
            invite_retry_interval: Duration::from_secs(2),
            prewarm: false,
            prewarm_recheck_after: Duration::from_secs(600),
            auto_ready: false,
            public_relays: public_relay::builtin_relays(),
            app_dir: None,
            log_hub: None,
            public_attempt_timeout: public_relay::ATTEMPT_TIMEOUT,
            relay_ping_interval: RELAY_PING_INTERVAL,
        }
    }
}

/// Messages to the core task.
#[allow(clippy::large_enum_variant)]
pub(crate) enum CoreMsg {
    LinkAttach { id: u64, tx: mpsc::Sender<String> },
    LinkDetach { id: u64 },
    LinkEvent { id: u64, event: LinkEvent },
    RelayOpened { id: u64 },
    RelayFailed { id: u64, code: String },
    RelayClosed { id: u64 },
    RelayMessage { id: u64, response: RelayResponse },
    Embedded { id: u64, event: embedded::Event },
    Rechecked { id: u64, ok: bool },
    RelayAttempt { id: u64, n: u32, max: u32 },
    Probed { id: u64, result: ProbeResult },
    ManualReport(Result<String, ()>),
    ReportFile(Result<String, ()>),
    LinkBad { id: u64 },
    Ui(UiCommand),
    UiAttach(oneshot::Sender<UiAttach>),
}

/// What a new `/ui` connection receives first.
pub(crate) struct UiAttach {
    state: String,
    replay: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct AppState {
    pub core: mpsc::Sender<CoreMsg>,
    ui_tx: broadcast::Sender<Arc<str>>,
    pub shutdown: watch::Receiver<bool>,
    pub next_link_id: Arc<AtomicU64>,
    port: u16,
}

/// Starts the whole app (local server + core) on `127.0.0.1:{port}` (port 0 allowed).
pub async fn start_app(opts: AppOptions) -> anyhow::Result<ServerHandle> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", opts.port))
        .await
        .with_context(|| format!("cannot bind 127.0.0.1:{}", opts.port))?;
    let addr = listener.local_addr()?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (core_tx, core_rx) = mpsc::channel(CORE_QUEUE);
    let (ui_tx, _) = broadcast::channel(UI_BROADCAST);

    let rng: SeedFn = opts.seed_source.unwrap_or_else(|| Box::new(crate::random_u64));
    let reports_on = opts.config.reports.as_str();
    let reports = ReportsHub::new(
        opts.app_dir,
        opts.log_hub.clone(),
        &opts.public_relays,
        opts.public_attempt_timeout,
    );
    if !opts.public_relays.is_empty() {
        if reports_on == crate::config::REPORTS_ON {
            tokio::spawn(reports.clone().send_pending());
        } else if reports_on == crate::config::REPORTS_OFF {
            reports.clear_pending();
        }
    }
    let session = Session::new(opts.config, opts.session, rng);
    let embedded_settings = EmbeddedSettings {
        tunnel_command: opts.tunnel_command,
        tunnel_args: opts.tunnel_args,
        tunnel_timeout: opts.tunnel_timeout,
        port: opts.embedded_relay_port,
        probe: opts.tunnel_probe,
        settle: opts.tunnel_settle,
        probe_timeout: opts.tunnel_probe_timeout,
    };
    let core_task = tokio::spawn(core_loop(
        session,
        core_rx,
        core_tx.clone(),
        ui_tx.clone(),
        opts.config_path,
        embedded_settings,
        (opts.invite_retry_attempts, opts.invite_retry_interval),
        SessionOptions {
            prewarm: opts.prewarm,
            auto_ready: opts.auto_ready,
            prewarm_recheck_after: opts.prewarm_recheck_after,
            public_relays: opts.public_relays,
        },
        Extras {
            reports,
            log: opts.log_hub,
            public_timeout: opts.public_attempt_timeout,
            ping_every: opts.relay_ping_interval,
        },
        shutdown_rx.clone(),
    ));

    let state = AppState {
        core: core_tx,
        ui_tx,
        shutdown: shutdown_rx.clone(),
        next_link_id: Arc::new(AtomicU64::new(0)),
        port: addr.port(),
    };
    let router = Router::new()
        .route("/", get(|| async { page("text/html; charset=utf-8", INDEX_HTML) }))
        .route("/overlay", get(|| async { page("text/html; charset=utf-8", OVERLAY_HTML) }))
        .route("/assets/app.css", get(|| async { page("text/css; charset=utf-8", APP_CSS) }))
        .route("/assets/app.js", get(|| async { page("text/javascript; charset=utf-8", APP_JS) }))
        .route(
            "/assets/playfield.js",
            get(|| async { page("text/javascript; charset=utf-8", PLAYFIELD_JS) }),
        )
        .route(
            "/assets/overlay.js",
            get(|| async { page("text/javascript; charset=utf-8", OVERLAY_JS) }),
        )
        .route("/link", get(link::handler))
        .route("/ui", get(ui_handler))
        .with_state(state);
    let mut graceful = shutdown_rx;
    let serve_task = tokio::spawn(async move {
        let serve =
            axum::serve(listener, router).tcp_nodelay(true).with_graceful_shutdown(async move {
                let _ = graceful.wait_for(|stop| *stop).await;
            });
        if let Err(err) = serve.await {
            tracing::warn!("local server stopped: {err}");
        }
    });
    tracing::info!("bms-battle listening on http://{addr}/");

    if opts.open_browser {
        let url = format!("http://127.0.0.1:{}/", addr.port());
        tokio::task::spawn_blocking(move || {
            if let Err(err) = webbrowser::open(&url) {
                tracing::warn!("cannot open the browser: {err}");
            }
        });
    }
    Ok(ServerHandle::new(addr, shutdown_tx, vec![serve_task, core_task]))
}

/// CLI entry: runs the app until Ctrl-C.
pub async fn run_app(opts: AppOptions) -> anyhow::Result<()> {
    let handle = start_app(opts).await?;
    tokio::signal::ctrl_c().await.context("cannot wait for Ctrl-C")?;
    handle.shutdown().await;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Static pages
// ---------------------------------------------------------------------------------------------

const INDEX_HTML: &str = include_str!("../ui/index.html");
const OVERLAY_HTML: &str = include_str!("../ui/overlay.html");
const APP_CSS: &str = include_str!("../ui/assets/app.css");
const APP_JS: &str = include_str!("../ui/assets/app.js");
const PLAYFIELD_JS: &str = include_str!("../ui/assets/playfield.js");
const OVERLAY_JS: &str = include_str!("../ui/assets/overlay.js");

fn page(content_type: &'static str, body: &'static str) -> Response {
    ([(CONTENT_TYPE, content_type), (CACHE_CONTROL, "no-store")], body).into_response()
}

// ---------------------------------------------------------------------------------------------
// /ui
// ---------------------------------------------------------------------------------------------

/// Browsers always send `Origin`; only this server's own pages are accepted. Clients without an
/// `Origin` header (non-browser tools on this PC) are allowed.
fn ui_origin_allowed(headers: &HeaderMap, port: u16) -> bool {
    let Some(origin) = headers.get(ORIGIN) else { return true };
    let Ok(origin) = origin.to_str() else { return false };
    origin == format!("http://127.0.0.1:{port}") || origin == format!("http://localhost:{port}")
}

async fn ui_handler(
    State(app): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !ui_origin_allowed(&headers, app.port) {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.max_message_size(UI_MAX_MESSAGE_BYTES)
        .max_frame_size(UI_MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| ui_connection(app, socket))
}

async fn attach_ui(app: &AppState) -> Option<UiAttach> {
    let (tx, rx) = oneshot::channel();
    app.core.send(CoreMsg::UiAttach(tx)).await.ok()?;
    rx.await.ok()
}

async fn send_text(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    text: String,
) -> bool {
    matches!(tokio::time::timeout(WRITE_TIMEOUT, sink.send(Message::Text(text))).await, Ok(Ok(())))
}

async fn ui_connection(app: AppState, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    // Subscribe first so nothing broadcast between attach and the first read is lost.
    let mut updates = app.ui_tx.subscribe();
    let mut shutdown = app.shutdown.clone();
    let Some(first) = attach_ui(&app).await else { return };
    if !send_text(&mut sink, first.state).await {
        return;
    }
    for text in first.replay {
        if !send_text(&mut sink, text).await {
            return;
        }
    }
    loop {
        tokio::select! {
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        // A malformed or unknown command is treated like an ignored one: the
                        // state is sent again.
                        let command = serde_json::from_str::<UiCommand>(&text)
                            .unwrap_or(UiCommand::Unknown);
                        if app.core.send(CoreMsg::Ui(command)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
            update = updates.recv() => {
                match update {
                    Ok(text) => {
                        if !send_text(&mut sink, text.to_string()).await {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::debug!("ui connection lagged by {skipped} messages; resyncing");
                        let Some(again) = attach_ui(&app).await else { break };
                        if !send_text(&mut sink, again.state).await {
                            break;
                        }
                        for text in again.replay {
                            if !send_text(&mut sink, text).await {
                                return;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = shutdown.changed() => break,
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), sink.close()).await;
}

// ---------------------------------------------------------------------------------------------
// Relay client
// ---------------------------------------------------------------------------------------------

struct RelayConn {
    id: u64,
    tx: mpsc::Sender<String>,
    task: JoinHandle<()>,
}

/// How a relay connection behaves.
#[derive(Clone, Copy)]
struct ClientTiming {
    attempts: u32,
    interval: Duration,
    connect_timeout: Duration,
    ping_every: Duration,
}

async fn relay_client(
    url: String,
    id: u64,
    core: mpsc::Sender<CoreMsg>,
    mut outgoing: mpsc::Receiver<String>,
    timing: ClientTiming,
) {
    let ClientTiming { attempts, interval, connect_timeout, ping_every } = timing;
    let attempts = attempts.max(1);
    let mut attempt = 1;
    let ws = loop {
        if attempt >= 2 {
            let _ = core.send(CoreMsg::RelayAttempt { id, n: attempt, max: attempts }).await;
        }
        match connect_relay_within(&url, connect_timeout).await {
            Ok(ws) => break ws,
            Err(err) => {
                // The URL is not logged: it can be a private tunnel address from an invite code.
                tracing::info!("cannot connect to the relay (attempt {attempt}/{attempts}): {err}");
                if attempt >= attempts {
                    let _ = core
                        .send(CoreMsg::RelayFailed { id, code: "unreachable".to_string() })
                        .await;
                    return;
                }
                attempt += 1;
                // A fresh tunnel name needs a few seconds before it resolves. Dropping the
                // request sender (leave) ends the wait.
                tokio::select! {
                    _ = tokio::time::sleep(interval) => {}
                    request = outgoing.recv() => {
                        if request.is_none() {
                            return;
                        }
                    }
                }
            }
        }
    };
    if core.send(CoreMsg::RelayOpened { id }).await.is_err() {
        return;
    }
    let (mut sink, mut stream) = ws.split();
    // A Ping now and then keeps quiet connections from being cut by the hosts in between.
    let mut ping = tokio::time::interval_at(
        tokio::time::Instant::now() + ping_every,
        ping_every.max(Duration::from_millis(10)),
    );
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = ping.tick() => {
                let sent = tokio::time::timeout(
                    WRITE_TIMEOUT,
                    sink.send(tungstenite::Message::Ping(Vec::new())),
                )
                .await;
                if !matches!(sent, Ok(Ok(()))) {
                    break;
                }
            }
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(tungstenite::Message::Text(text))) => {
                        match serde_json::from_str::<RelayResponse>(&text) {
                            Ok(response) => {
                                if core.send(CoreMsg::RelayMessage { id, response }).await.is_err() {
                                    return;
                                }
                            }
                            Err(err) => tracing::debug!("ignoring malformed relay message: {err}"),
                        }
                    }
                    Some(Ok(tungstenite::Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
            request = outgoing.recv() => {
                match request {
                    Some(text) => {
                        let sent = tokio::time::timeout(
                            WRITE_TIMEOUT,
                            sink.send(tungstenite::Message::Text(text)),
                        )
                        .await;
                        if !matches!(sent, Ok(Ok(()))) {
                            break;
                        }
                    }
                    None => {
                        // Asked to disconnect: queued requests are already flushed.
                        let _ = tokio::time::timeout(
                            Duration::from_secs(2),
                            sink.send(tungstenite::Message::Close(None)),
                        )
                        .await;
                        return;
                    }
                }
            }
        }
    }
    let _ = core.send(CoreMsg::RelayClosed { id }).await;
}

pub(crate) type RelaySocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// rustls needs a process-wide crypto provider before the first TLS connection (the tungstenite
/// features used here enable none). Installing twice is harmless.
fn install_crypto_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

pub(crate) async fn connect_relay(url: &str) -> anyhow::Result<RelaySocket> {
    connect_relay_within(url, RELAY_CONNECT_TIMEOUT).await
}

pub(crate) async fn connect_relay_within(
    url: &str,
    limit: Duration,
) -> anyhow::Result<RelaySocket> {
    use tungstenite::client::IntoClientRequest;
    if !(url.starts_with("ws://") || url.starts_with("wss://")) {
        anyhow::bail!("the relay URL must start with ws:// or wss://");
    }
    if url.starts_with("wss://") {
        install_crypto_provider();
    }
    let request = url.into_client_request()?;
    let config = tungstenite::protocol::WebSocketConfig {
        max_message_size: Some(RELAY_MAX_MESSAGE_BYTES),
        max_frame_size: Some(RELAY_MAX_MESSAGE_BYTES),
        ..Default::default()
    };
    let connect = tokio_tungstenite::connect_async_with_config(request, Some(config), true);
    let (ws, _) = tokio::time::timeout(limit, connect).await.context("connection timed out")??;
    Ok(ws)
}

// ---------------------------------------------------------------------------------------------
// Core task
// ---------------------------------------------------------------------------------------------

struct Core {
    session: Session,
    link: Option<(u64, mpsc::Sender<String>)>,
    relay: Option<RelayConn>,
    next_relay_id: u64,
    core_tx: mpsc::Sender<CoreMsg>,
    ui_tx: broadcast::Sender<Arc<str>>,
    config_path: Option<PathBuf>,
    embedded_settings: EmbeddedSettings,
    relay_retry_attempts: u32,
    relay_retry_interval: Duration,
    embedded: Option<(u64, Embedded)>,
    next_embedded_id: u64,
    /// The stop of the previous embedded relay, so a new one waits for its port.
    last_stop: Option<JoinHandle<()>>,
    tunnel_known: Option<bool>,
    extras: Extras,
    /// What the log was last told to hide.
    last_secrets: Vec<crate::logging::Secret>,
}

/// Server-side parts the session does not know about.
struct Extras {
    reports: Arc<ReportsHub>,
    log: Option<Arc<LogHub>>,
    public_timeout: Duration,
    ping_every: Duration,
}

impl Core {
    /// Tells the log what to hide when that changed.
    fn sync_secrets(&mut self) {
        let Some(log) = self.extras.log.clone() else { return };
        let secrets = self.session.secrets();
        if secrets != self.last_secrets {
            log.set_secrets(self.session.owner_id(), secrets.clone());
            self.last_secrets = secrets;
        }
    }

    fn handle_report(&mut self, event: ReportEvent) {
        let hub = self.extras.reports.clone();
        match event {
            ReportEvent::Snapshot(data) => {
                let report = hub.build_session(&data);
                hub.write_pending(&data.instance, &report, 0);
            }
            ReportEvent::Final(data) => {
                let report = hub.build_session(&data);
                let path = hub.write_pending(&data.instance, &report, 0);
                tokio::spawn(async move {
                    match hub.send(&report).await {
                        Ok(_) => {
                            if let Some(path) = path {
                                let _ = std::fs::remove_file(path);
                            }
                        }
                        Err(err) => {
                            tracing::debug!("the match record could not be sent: {err}");
                            if let Some(path) = path {
                                hub.note_failure(&path);
                            }
                        }
                    }
                });
            }
            ReportEvent::Consent(consent) => {
                if consent == crate::config::REPORTS_OFF {
                    hub.clear_pending();
                }
            }
            ReportEvent::Manual { data, action, comment, contact } => match action {
                ManualAction::Preview => {
                    let json = hub.preview(&data);
                    self.broadcast(UiStream::ReportPreview { json }.to_json());
                }
                ManualAction::Send => {
                    let report = hub.build_manual(&data, &comment, &contact);
                    let core = self.core_tx.clone();
                    tokio::spawn(async move {
                        let result = hub.send(&report).await.map_err(|err| {
                            tracing::debug!("the report could not be sent: {err}");
                        });
                        let _ = core.send(CoreMsg::ManualReport(result)).await;
                    });
                }
                ManualAction::Save => {
                    let report = hub.build_manual(&data, &comment, &contact);
                    let result = hub.save_file(&report).ok_or(());
                    if result.is_err() {
                        tracing::warn!("cannot save the report file");
                    }
                    let _ = self.core_tx.try_send(CoreMsg::ReportFile(result));
                }
            },
        }
    }

    /// Re-checks whether a tunnel program exists and tells the session when that changed.
    fn refresh_tunnel_available(&mut self, queue: &mut std::collections::VecDeque<Input>) -> bool {
        let available = self.embedded_settings.locate_tunnel().is_some();
        if self.tunnel_known != Some(available) {
            self.tunnel_known = Some(available);
            queue.push_back(Input::TunnelAvailable(available));
        }
        available
    }

    fn stop_embedded(&mut self) {
        if let Some((_, run)) = self.embedded.take() {
            self.last_stop = Some(run.stop());
        }
    }

    fn broadcast(&self, text: String) {
        // No receiver is fine (no UI connected).
        let _ = self.ui_tx.send(Arc::from(text));
    }

    /// The state without the continuously changing progress times: it differs from the last one
    /// only when something other than the clock changed.
    fn state_key(&self, now: Instant) -> String {
        let mut state = self.session.ui_state(now);
        if let Some(progress) = state.relay_progress.as_mut() {
            progress.elapsed_ms = 0;
            progress.remaining_ms = None;
        }
        if let Some(progress) = state.prewarm.progress.as_mut() {
            progress.elapsed_ms = 0;
            progress.remaining_ms = None;
        }
        state.tunnel_retry_after_ms = state.tunnel_retry_after_ms.map(|_| 1);
        serde_json::to_string(&state).unwrap_or_default()
    }

    fn state_json(&self, now: Instant) -> String {
        serde_json::to_string(&self.session.ui_state(now))
            .map(|body| format!("{{\"type\":\"state\",{}", &body[1..]))
            .unwrap_or_default()
    }

    /// Feeds `input` to the session and executes the outputs (including follow-up inputs).
    fn run_input(&mut self, input: Input) {
        let mut queue = std::collections::VecDeque::from([input]);
        while let Some(input) = queue.pop_front() {
            let outputs = self.session.handle(Instant::now(), input);
            self.dispatch(outputs, &mut queue);
        }
        self.sync_secrets();
    }

    fn dispatch(&mut self, outputs: Vec<Output>, queue: &mut std::collections::VecDeque<Input>) {
        for output in outputs {
            match output {
                Output::Link(command) => {
                    let Some((_, tx)) = &self.link else { continue };
                    match serde_json::to_string(&command) {
                        Ok(text) => {
                            if tx.try_send(text).is_err() {
                                tracing::warn!("link queue is full; command dropped");
                            }
                        }
                        Err(err) => tracing::warn!("cannot serialize link command: {err}"),
                    }
                }
                Output::RelayConnect(url) => {
                    if let Some(old) = self.relay.take() {
                        old.task.abort();
                    }
                    self.next_relay_id += 1;
                    let id = self.next_relay_id;
                    let (tx, rx) = mpsc::channel(CORE_QUEUE);
                    // Invite codes (any relay other than the configured one or the embedded one
                    // on this PC) are retried: a fresh tunnel name resolves a few seconds late.
                    let retry =
                        url != self.session.relay_url() && !url.starts_with("ws://127.0.0.1:");
                    let attempts = if retry { self.relay_retry_attempts } else { 1 };
                    let timing = ClientTiming {
                        attempts,
                        interval: self.relay_retry_interval,
                        connect_timeout: RELAY_CONNECT_TIMEOUT,
                        ping_every: self.extras.ping_every,
                    };
                    let task =
                        tokio::spawn(relay_client(url, id, self.core_tx.clone(), rx, timing));
                    self.relay = Some(RelayConn { id, tx, task });
                }
                Output::RelayConnectPublic(url) => {
                    if let Some(old) = self.relay.take() {
                        old.task.abort();
                    }
                    self.next_relay_id += 1;
                    let id = self.next_relay_id;
                    let (tx, rx) = mpsc::channel(CORE_QUEUE);
                    // One attempt per relay of the list, limited in time (5.2).
                    let timing = ClientTiming {
                        attempts: 1,
                        interval: self.relay_retry_interval,
                        connect_timeout: self.extras.public_timeout,
                        ping_every: self.extras.ping_every,
                    };
                    let task =
                        tokio::spawn(relay_client(url, id, self.core_tx.clone(), rx, timing));
                    self.relay = Some(RelayConn { id, tx, task });
                }
                Output::PublicProbe { id, urls } => {
                    let core = self.core_tx.clone();
                    let timeout = self.extras.public_timeout;
                    tokio::spawn(async move {
                        let result = public_relay::probe(&urls, timeout).await;
                        let _ = core.send(CoreMsg::Probed { id, result }).await;
                    });
                }
                Output::Report(event) => self.handle_report(event),
                Output::Relay(request) => {
                    let Some(conn) = &self.relay else { continue };
                    match serde_json::to_string(&request) {
                        Ok(text) => {
                            if conn.tx.try_send(text).is_err() {
                                tracing::warn!("relay queue is full; request dropped");
                            }
                        }
                        Err(err) => tracing::warn!("cannot serialize relay request: {err}"),
                    }
                }
                Output::RelayDisconnect => {
                    // Dropping the sender lets the client flush and close by itself.
                    self.relay = None;
                }
                Output::EmbeddedStart(plan) => {
                    self.stop_embedded();
                    let tunnel = if plan.tunnel {
                        self.refresh_tunnel_available(queue);
                        self.embedded_settings.locate_tunnel()
                    } else {
                        None
                    };
                    self.next_embedded_id += 1;
                    let id = self.next_embedded_id;
                    let run = Embedded::start(
                        id,
                        plan,
                        self.embedded_settings.clone(),
                        tunnel,
                        self.last_stop.take(),
                        self.core_tx.clone(),
                    );
                    self.embedded = Some((id, run));
                }
                Output::EmbeddedStop => self.stop_embedded(),
                Output::EmbeddedReset => {
                    if let Some((_, run)) = &self.embedded {
                        run.reset();
                    }
                }
                Output::EmbeddedRecheck { invite_url } => {
                    let id = self.embedded.as_ref().map_or(0, |(id, _)| *id);
                    let core = self.core_tx.clone();
                    tokio::spawn(async move {
                        let ok = embedded::probe_once(&invite_url).await;
                        let _ = core.send(CoreMsg::Rechecked { id, ok }).await;
                    });
                }
                Output::Ui(stream) => self.broadcast(stream.to_json()),
                Output::SaveConfig(config) => {
                    if let Some(path) = &self.config_path {
                        let result = config.save(path);
                        if let Err(err) = &result {
                            tracing::warn!("cannot save {}: {err}", path.display());
                        }
                        queue.push_back(Input::ConfigSaved(result.err().map(|e| e.to_string())));
                    }
                }
            }
        }
    }

    fn attach_reply(&self) -> UiAttach {
        let now = Instant::now();
        UiAttach {
            state: self.state_json(now),
            replay: self.session.ui_replay().iter().map(|s| s.to_json()).collect(),
        }
    }

    /// Returns true when a UI command was handled (the state is then pushed at once).
    fn handle_msg(&mut self, msg: CoreMsg) -> bool {
        match msg {
            CoreMsg::LinkAttach { id, tx } => {
                // Replacing the sender closes the older connection.
                self.link = Some((id, tx));
                self.run_input(Input::LinkConnected);
            }
            CoreMsg::LinkDetach { id } => {
                if self.link.as_ref().is_some_and(|(current, _)| *current == id) {
                    self.link = None;
                    self.run_input(Input::LinkDisconnected);
                }
            }
            CoreMsg::LinkEvent { id, event } => {
                if !self.link.as_ref().is_some_and(|(current, _)| *current == id) {
                    return false;
                }
                if let LinkEvent::Hello { protocol, app, version, .. } = &event
                    && *protocol != PROTOCOL
                {
                    tracing::warn!(
                        "BMZ link protocol mismatch ({app} {version}: {protocol}, expected {PROTOCOL}); disconnecting"
                    );
                    self.link = None;
                    self.run_input(Input::LinkDisconnected);
                    return false;
                }
                // The session reads the capabilities (`caps`) of a hello.
                self.run_input(Input::Link(event));
            }
            CoreMsg::RelayOpened { id } => {
                if self.relay.as_ref().is_some_and(|r| r.id == id) {
                    self.run_input(Input::RelayOpened);
                }
            }
            CoreMsg::RelayFailed { id, code } => {
                if self.relay.as_ref().is_some_and(|r| r.id == id) {
                    self.relay = None;
                    self.run_input(Input::RelayFailed(code));
                }
            }
            CoreMsg::RelayClosed { id } => {
                if self.relay.as_ref().is_some_and(|r| r.id == id) {
                    self.relay = None;
                    self.run_input(Input::RelayClosed);
                }
            }
            CoreMsg::RelayMessage { id, response } => {
                if self.relay.as_ref().is_some_and(|r| r.id == id) {
                    self.run_input(Input::Relay(response));
                }
            }
            CoreMsg::Embedded { id, event } => {
                if self.embedded.as_ref().is_some_and(|(current, _)| *current == id) {
                    self.run_input(match event {
                        embedded::Event::Ready { connect_url, invite_url, scope } => {
                            Input::EmbeddedReady { connect_url, invite_url, scope }
                        }
                        embedded::Event::Failed(code) => Input::EmbeddedFailed(code),
                        embedded::Event::Stage(stage) => Input::EmbeddedStage(stage),
                        embedded::Event::Closed => Input::EmbeddedClosed,
                    });
                }
            }
            CoreMsg::Rechecked { id, ok } => {
                if self.embedded.as_ref().is_some_and(|(current, _)| *current == id) {
                    self.run_input(Input::EmbeddedRechecked(ok));
                }
            }
            CoreMsg::RelayAttempt { id, n, max } => {
                if self.relay.as_ref().is_some_and(|r| r.id == id) {
                    self.run_input(Input::RelayAttempt { n, max });
                }
            }
            CoreMsg::Probed { id, result } => {
                self.run_input(Input::PublicProbed { id, result });
            }
            CoreMsg::ManualReport(result) => self.run_input(Input::ManualReport(result)),
            CoreMsg::ReportFile(result) => self.run_input(Input::ReportFileSaved(result)),
            CoreMsg::LinkBad { id } => {
                if self.link.as_ref().is_some_and(|(current, _)| *current == id) {
                    self.run_input(Input::LinkBadMessage);
                }
            }
            CoreMsg::Ui(command) => {
                self.run_input(Input::Ui(command));
                return true;
            }
            CoreMsg::UiAttach(reply) => {
                let _ = reply.send(self.attach_reply());
            }
        }
        false
    }
}

async fn core_loop(
    session: Session,
    mut rx: mpsc::Receiver<CoreMsg>,
    core_tx: mpsc::Sender<CoreMsg>,
    ui_tx: broadcast::Sender<Arc<str>>,
    config_path: Option<PathBuf>,
    embedded_settings: EmbeddedSettings,
    relay_retry: (u32, Duration),
    session_options: SessionOptions,
    extras: Extras,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut core = Core {
        session,
        link: None,
        relay: None,
        next_relay_id: 0,
        core_tx,
        ui_tx,
        config_path,
        embedded_settings,
        relay_retry_attempts: relay_retry.0,
        relay_retry_interval: relay_retry.1,
        embedded: None,
        next_embedded_id: 0,
        last_stop: None,
        tunnel_known: None,
        extras,
        last_secrets: Vec::new(),
    };
    // A wake-up at a decided time is only as exact as the system timer (docs/battle.md 21.2).
    let _fine_timer = crate::timer::FineTimer::request();
    let mut queue = std::collections::VecDeque::new();
    queue.push_back(Input::Setup(session_options));
    core.refresh_tunnel_available(&mut queue);
    while let Some(input) = queue.pop_front() {
        core.run_input(input);
    }
    let mut ticker = tokio::time::interval(STATE_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_key = String::new();
    let mut last_sent = Instant::now() - STATE_INTERVAL;
    loop {
        let mut force = false;
        // Wake at the session's own deadline (a release that is due), not only at the next
        // STATE_INTERVAL tick (docs/battle.md 21.2). A deadline that is already past was handled
        // (or is waiting for something else) by the poll below, so it is left to the ticker.
        let wake = core
            .session
            .next_deadline()
            .filter(|at| *at > Instant::now())
            .map(tokio::time::Instant::from_std);
        tokio::select! {
            msg = rx.recv() => {
                let Some(msg) = msg else { break };
                force = core.handle_msg(msg);
            }
            _ = ticker.tick() => {}
            _ = async {
                match wake {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending::<()>().await,
                }
            } => {}
            _ = shutdown.changed() => break,
        }
        let now = Instant::now();
        let mut outputs = core.session.poll(now);
        let mut queue = std::collections::VecDeque::new();
        core.dispatch(std::mem::take(&mut outputs), &mut queue);
        while let Some(input) = queue.pop_front() {
            core.run_input(input);
        }
        // `state` goes out at most every STATE_INTERVAL, and at once after a UI command (which
        // is also how an ignored command gets its answer).
        // While a progress display runs it is refreshed at least once per second.
        let key = core.state_key(now);
        let since = now.duration_since(last_sent);
        let refresh = core.session.progress_active() && since >= PROGRESS_REFRESH;
        if force || ((key != last_key || refresh) && since >= STATE_INTERVAL) {
            let state = core.state_json(now);
            core.broadcast(state);
            last_key = key;
            last_sent = now;
        }
    }
    if let Some(conn) = core.relay.take() {
        conn.task.abort();
    }
    // Stop the embedded relay and the tunnel program before the core goes away.
    core.stop_embedded();
    if let Some(stop) = core.last_stop.take() {
        let _ = tokio::time::timeout(Duration::from_secs(2), stop).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::MaybeTlsStream;

    /// S1 (docs/battle.md 21.2): the connection of the tool to a relay has `TCP_NODELAY`.
    #[tokio::test]
    async fn s1_the_relay_connection_turns_nagle_off() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            tokio_tungstenite::accept_async(stream).await.expect("handshake")
        });
        let ws = connect_relay_within(&format!("ws://{addr}/room"), Duration::from_secs(5))
            .await
            .expect("connect");
        let MaybeTlsStream::Plain(stream) = ws.get_ref() else { panic!("not a plain socket") };
        assert!(stream.nodelay().expect("nodelay"));
        drop(server.await);
    }

    /// S1: the two listeners (`/link` and `/ui` of the tool, and the relay) set `TCP_NODELAY` on
    /// every connection they accept. axum does not show the accepted socket to the handlers, so
    /// this checks that every `serve` call asks for it.
    #[test]
    fn s1_every_listener_turns_nagle_off() {
        for (file, source) in
            [("server.rs", include_str!("server.rs")), ("relay.rs", include_str!("relay.rs"))]
        {
            let serves = source.matches(concat!("axum::", "serve(")).count();
            let nodelay = source.matches(concat!(".tcp_", "nodelay(true)")).count();
            assert!(serves >= 1, "{file} serves nothing?");
            assert_eq!(nodelay, serves, "{file}: every serve call needs tcp_nodelay(true)");
        }
    }
}
