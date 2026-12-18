//! Embedded relay and tunnel (docs/battle.md 12.3, 12.4): the processes and sockets behind
//! "create a room without a relay URL". The session decides *what* to do; this module does it.

use crate::relay::{self, RelayControl};
use crate::server::CoreMsg;
use crate::session::{EmbeddedPlan, EmbeddedStage, InviteScope};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// Default port of the embedded relay.
pub const DEFAULT_PORT: u16 = bms_battle_proto::DEFAULT_RELAY_PORT;
/// Default time to wait for the tunnel URL.
pub const DEFAULT_TUNNEL_TIMEOUT: Duration = Duration::from_secs(30);
/// Default wait between the tunnel URL appearing and the first probe.
pub const DEFAULT_TUNNEL_SETTLE: Duration = Duration::from_secs(6);
/// Default time allowed for settle + probing.
pub const DEFAULT_TUNNEL_PROBE_TIMEOUT: Duration = Duration::from_secs(90);
/// Placeholder in tunnel arguments that is replaced by the embedded relay's port.
pub const PORT_PLACEHOLDER: &str = "{port}";
/// Longest text kept while looking for the tunnel URL across read boundaries.
/// Longest unterminated output kept per stream.
const MAX_LINE_BYTES: usize = 64 * 1024;
/// Pause after an authoritative server knows the name.
const SETTLE_MARGIN: Duration = Duration::from_millis(500);
/// Added to `settle` when the authoritative DNS check cannot be used.
const FALLBACK_EXTRA_SETTLE: Duration = Duration::from_secs(4);
const PROBE_INTERVAL: Duration = Duration::from_secs(2);
const PROBE_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a stop waits for the previous embedded relay to release its port.
const PREVIOUS_STOP_WAIT: Duration = Duration::from_secs(3);

/// Server-side settings of the embedded relay and tunnel (see `AppOptions`).
#[derive(Debug, Clone)]
pub struct EmbeddedSettings {
    /// Tunnel program; `None` looks for `cloudflared`.
    pub tunnel_command: Option<PathBuf>,
    /// Arguments of the tunnel program; `None` uses the `cloudflared` ones. `{port}` is replaced
    /// by the embedded relay's port.
    pub tunnel_args: Option<Vec<String>>,
    pub tunnel_timeout: Duration,
    /// Port of the embedded relay; `0` picks a free one.
    pub port: u16,
    /// Open `wss://<host>/room` until it works before announcing the tunnel.
    pub probe: bool,
    /// Wait before the first probe: the name is printed ~2 s before it exists in DNS, and an
    /// early lookup gets a negative answer that resolvers cache for a minute.
    pub settle: Duration,
    /// Time allowed for settle + probing (starts when the URL has been found).
    pub probe_timeout: Duration,
}

impl Default for EmbeddedSettings {
    fn default() -> Self {
        Self {
            tunnel_command: None,
            tunnel_args: None,
            tunnel_timeout: DEFAULT_TUNNEL_TIMEOUT,
            port: DEFAULT_PORT,
            probe: true,
            settle: DEFAULT_TUNNEL_SETTLE,
            probe_timeout: DEFAULT_TUNNEL_PROBE_TIMEOUT,
        }
    }
}

impl EmbeddedSettings {
    /// The tunnel program to use, if any: the configured one, else `cloudflared` next to the
    /// executable, else on `PATH`.
    pub fn locate_tunnel(&self) -> Option<PathBuf> {
        self.tunnel_command.clone().or_else(find_cloudflared)
    }

    fn args_for(&self, port: u16) -> Vec<String> {
        match &self.tunnel_args {
            Some(args) => {
                args.iter().map(|a| a.replace(PORT_PLACEHOLDER, &port.to_string())).collect()
            }
            None => ["tunnel", "--no-autoupdate", "--url"]
                .iter()
                .map(|s| (*s).to_string())
                .chain([format!("http://127.0.0.1:{port}")])
                .collect(),
        }
    }
}

fn find_cloudflared() -> Option<PathBuf> {
    let name = format!("cloudflared{}", std::env::consts::EXE_SUFFIX);
    let beside_exe = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(&name)))
        .filter(|path| path.is_file());
    beside_exe.or_else(|| {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|dir| dir.join(&name))
            .find(|candidate| candidate.is_file())
    })
}

/// This PC's LAN address, found by "connecting" a UDP socket (no packet is sent). `None` when
/// there is no usable route.
fn lan_ip() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

/// Looks for the first `https://<name>.trycloudflare.com` in `text` and returns the host.
/// `api.trycloudflare.com` (the service endpoint mentioned in errors) is not a tunnel.
pub fn find_tunnel_host(text: &str) -> Option<String> {
    const SUFFIX: &str = ".trycloudflare.com";
    for (at, _) in text.match_indices("https://") {
        let rest = &text[at + "https://".len()..];
        let label_len =
            rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'-').count();
        let (label, after) = rest.split_at(label_len);
        if (1..=63).contains(&label_len)
            && !label.eq_ignore_ascii_case("api")
            && after.len() >= SUFFIX.len()
            && after.as_bytes()[..SUFFIX.len()].eq_ignore_ascii_case(SUFFIX.as_bytes())
        {
            return Some(format!("{}{SUFFIX}", label.to_ascii_lowercase()));
        }
    }
    None
}

/// Reads `reader` to its end (so the child never blocks on a full pipe) and reports the first
/// tunnel host on `found`.
async fn scan_for_tunnel_host<R: AsyncRead + Unpin>(
    mut reader: R,
    found: mpsc::Sender<String>,
    rate_limited: Arc<AtomicBool>,
) {
    let mut buf = [0_u8; 2048];
    // The unterminated end of the stream so far (lines can be split over reads).
    let mut tail: Vec<u8> = Vec::new();
    let mut done = false;
    loop {
        let n = match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        tail.extend_from_slice(&buf[..n]);
        while let Some(end) = tail.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = tail.drain(..=end).collect();
            scan_line(&String::from_utf8_lossy(&line), &found, &rate_limited, &mut done);
        }
        // The address is looked for in the unfinished line as well (it is complete once its
        // suffix has arrived); a rate-limit message only counts once its line is complete.
        if !done && let Some(host) = find_tunnel_host(&String::from_utf8_lossy(&tail)) {
            let _ = found.try_send(host);
            done = true;
        }
        if tail.len() > MAX_LINE_BYTES {
            // A line this long is not ours: keep only its end.
            tail.drain(..tail.len() - MAX_LINE_BYTES / 2);
        }
    }
    // The last line (often the 429 message) may lack a newline.
    if !tail.is_empty() {
        scan_line(&String::from_utf8_lossy(&tail), &found, &rate_limited, &mut done);
    }
}

/// Handles one complete line of the tunnel program's output.
fn scan_line(line: &str, found: &mpsc::Sender<String>, rate_limited: &AtomicBool, done: &mut bool) {
    let line = line.trim_end();
    // The tunnel program's own words (they contain the public address: debug level only).
    tracing::debug!("tunnel output: {line}");
    if is_rate_limit_line(line) {
        rate_limited.store(true, Ordering::Relaxed);
    }
    if !*done && let Some(host) = find_tunnel_host(line) {
        let _ = found.try_send(host);
        *done = true;
    }
}

/// A running tunnel program.
struct Tunnel {
    child: Child,
    readers: Vec<JoinHandle<()>>,
}

impl Tunnel {
    /// Kills the child and waits for it. (`kill_on_drop` covers every path that skips this.)
    async fn stop(mut self) {
        tracing::debug!("killing the tunnel program (pid {:?})", self.child.id());
        let _ = self.child.kill().await;
        for reader in &self.readers {
            reader.abort();
        }
    }
}

/// How the tunnel program's first phase (until it prints its address) ended.
enum FirstPhase {
    Found(String),
    /// The program (or its output) ended without an address.
    Ended,
    Timeout,
    Stopped,
}

/// True for a line of the tunnel program that reports the quick-tunnel service refusing to
/// provision a tunnel because of rate limiting (HTTP 429), e.g.
/// `quick tunnel provisioning failed with status 429: ...`.
pub fn is_rate_limit_line(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    let bytes = line.as_bytes();
    line.match_indices("429").any(|(at, _)| {
        // 429 must be a whole number: no digit right before or after it.
        let before_ok = at == 0 || !bytes[at - 1].is_ascii_digit();
        let after = &line[at + 3..];
        let after_ok = after.bytes().next().is_none_or(|b| !b.is_ascii_digit());
        before_ok
            && after_ok
            && (line[..at].ends_with("status ")
                || after.trim_start().starts_with("too many requests")
                || line.contains("provisioning failed"))
    })
}

/// Starts the tunnel program and waits for its URL. Err carries nothing secret.
///
/// Cloudflare's quick-tunnel service answers "429" when it is asked for too many tunnels; the
/// program then exits at once. That is reported as [`TunnelError::RateLimited`] and is NOT
/// retried: repeated requests only prolong the block.
async fn start_tunnel(
    command: &Path,
    args: &[String],
    settings: &EmbeddedSettings,
    events: &Events,
    stop: &mut oneshot::Receiver<()>,
) -> Result<(Tunnel, String), TunnelError> {
    let timeout = settings.tunnel_timeout;
    let deadline = tokio::time::Instant::now() + timeout;
    let (mut tunnel, outcome) = {
        let mut cmd = Command::new(command);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = cmd.spawn().map_err(|err| {
            tracing::info!("cannot start the tunnel program: {err}");
            TunnelError::Failed
        })?;
        tracing::debug!("tunnel program spawned (pid {:?}, args {args:?})", child.id());
        crate::job::bind_to_process_lifetime(&child);
        let (found_tx, mut found_rx) = mpsc::channel::<String>(2);
        let rate_limited = Arc::new(AtomicBool::new(false));
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            readers.push(tokio::spawn(scan_for_tunnel_host(
                out,
                found_tx.clone(),
                rate_limited.clone(),
            )));
        }
        if let Some(err) = child.stderr.take() {
            readers.push(tokio::spawn(scan_for_tunnel_host(
                err,
                found_tx.clone(),
                rate_limited.clone(),
            )));
        }
        drop(found_tx);
        let mut tunnel = Tunnel { child, readers };
        let first = tokio::select! {
            host = found_rx.recv() => host.map_or(FirstPhase::Ended, FirstPhase::Found),
            status = tunnel.child.wait() => {
                tracing::info!("the tunnel program ended early: {status:?}");
                FirstPhase::Ended
            }
            _ = tokio::time::sleep_until(deadline) => {
                tracing::info!("no tunnel address within {timeout:?}");
                FirstPhase::Timeout
            }
            _ = &mut *stop => FirstPhase::Stopped,
        };
        match first {
            FirstPhase::Found(host) => (tunnel, Ok(host)),
            FirstPhase::Timeout => (tunnel, Err(TunnelError::Failed)),
            FirstPhase::Stopped => (tunnel, Err(TunnelError::Stopped)),
            FirstPhase::Ended => {
                // Let the readers finish so a rate-limit message is not missed.
                for reader in &mut tunnel.readers {
                    let _ = tokio::time::timeout(Duration::from_millis(500), reader).await;
                }
                if rate_limited.load(Ordering::Relaxed) {
                    tracing::info!("the tunnel service refused (rate limited); not retrying");
                    (tunnel, Err(TunnelError::RateLimited))
                } else {
                    (tunnel, Err(TunnelError::Failed))
                }
            }
        }
    };
    // A fresh tunnel name is printed several seconds before it resolves and accepts
    // connections: announce it only once a WebSocket to it can be opened.
    if let Ok(host) = &outcome {
        tracing::debug!("tunnel address found: {host}");
    }
    let outcome = match outcome {
        Ok(host) if settings.probe => {
            let probe_deadline = tokio::time::Instant::now() + settings.probe_timeout;
            tokio::select! {
                () = async {
                    tracing::debug!("stage: settle ({:?})", settings.settle);
                    events.send(Event::Stage(EmbeddedStage::Settle(settings.settle))).await;
                    settle(&host, settings, probe_deadline).await;
                    tracing::debug!("stage: probe");
                    events.send(Event::Stage(EmbeddedStage::Probe)).await;
                    probe_until_reachable(&host).await;
                } => Ok(host),
                status = tunnel.child.wait() => {
                    tracing::info!("the tunnel program ended early: {status:?}");
                    Err(TunnelError::Failed)
                }
                _ = tokio::time::sleep_until(probe_deadline) => {
                    tracing::info!("the tunnel address did not become reachable in time");
                    Err(TunnelError::Failed)
                }
                _ = &mut *stop => Err(TunnelError::Stopped),
            }
        }
        other => other,
    };
    match outcome {
        Ok(host) => Ok((tunnel, host)),
        Err(err) => {
            tunnel.stop().await;
            Err(err)
        }
    }
}

/// Waits until the fresh tunnel name can be looked up safely. A lookup through the system
/// resolver before the name exists is cached as "no such name" for about a minute, so the zone's
/// authoritative servers are asked first (nothing is cached by that). When DNS over UDP is not
/// usable, a plain timer (longer than `settle`) is the fallback.
async fn settle(host: &str, settings: &EmbeddedSettings, deadline: tokio::time::Instant) {
    let started = tokio::time::Instant::now();
    match crate::dns::wait_for_record(host, deadline).await {
        crate::dns::RecordWait::Exists => {
            tracing::debug!("settle: the name exists after {:?}", started.elapsed());
            // A little margin for the recursive resolvers to see it.
            tokio::time::sleep(SETTLE_MARGIN).await;
        }
        crate::dns::RecordWait::Unusable => {
            let wait = (settings.settle + FALLBACK_EXTRA_SETTLE).saturating_sub(started.elapsed());
            tracing::debug!("settle: DNS check unusable; waiting {wait:?} instead");
            tokio::time::sleep(wait).await;
        }
        // The name never appeared: the probe deadline ends the attempt.
        crate::dns::RecordWait::Timeout => std::future::pending::<()>().await,
    }
}

/// Opens (and at once closes) a WebSocket to the tunnel every 2 s until that works. Never
/// returns on its own otherwise; the caller bounds it.
async fn probe_until_reachable(host: &str) {
    let url = format!("wss://{host}/room");
    let started = tokio::time::Instant::now();
    for attempt_no in 1_u32.. {
        let attempt =
            tokio::time::timeout(PROBE_ATTEMPT_TIMEOUT, crate::server::connect_relay(&url));
        let began = tokio::time::Instant::now();
        match attempt.await {
            Ok(Ok(mut socket)) => {
                let _ = tokio::time::timeout(Duration::from_secs(1), socket.close(None)).await;
                tracing::debug!(
                    "probe {attempt_no} succeeded after {:?} ({:?} in total)",
                    began.elapsed(),
                    started.elapsed()
                );
                return;
            }
            Ok(Err(err)) => tracing::debug!(
                "probe {attempt_no} failed after {:?} ({:?} in total): {err:#}",
                began.elapsed(),
                started.elapsed()
            ),
            Err(_) => tracing::debug!(
                "probe {attempt_no} timed out after {:?} ({:?} in total)",
                began.elapsed(),
                started.elapsed()
            ),
        }
        tokio::time::sleep(PROBE_INTERVAL).await;
    }
}

enum TunnelError {
    Failed,
    /// The tunnel service answered 429.
    RateLimited,
    Stopped,
}

/// What the server layer hears from an embedded setup.
pub enum Event {
    Stage(EmbeddedStage),
    Ready {
        connect_url: String,
        invite_url: String,
        scope: InviteScope,
    },
    Failed(String),
    /// The tunnel program ended while the endpoint was up (everything has been torn down).
    Closed,
}

struct Events {
    id: u64,
    core: mpsc::Sender<CoreMsg>,
}

impl Events {
    async fn send(&self, event: Event) {
        let _ = self.core.send(CoreMsg::Embedded { id: self.id, event }).await;
    }
}

/// Handle of a running embedded setup. Dropping it also stops everything.
pub struct Embedded {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
    control: Arc<Mutex<Option<RelayControl>>>,
}

impl Embedded {
    /// Starts the setup in a task. `tunnel_command` is the program to use when the plan allows a
    /// tunnel (`None`: no tunnel available). `previous` is a stop still in progress whose port
    /// must be free first. Exactly one [`Event`] is sent to `core` as `CoreMsg::Embedded { id }`
    /// unless stopped first.
    pub(crate) fn start(
        id: u64,
        plan: EmbeddedPlan,
        settings: EmbeddedSettings,
        tunnel_command: Option<PathBuf>,
        previous: Option<JoinHandle<()>>,
        core: mpsc::Sender<CoreMsg>,
    ) -> Self {
        let (stop_tx, stop_rx) = oneshot::channel();
        let events = Events { id, core };
        let control = Arc::new(Mutex::new(None));
        let task = tokio::spawn(run(
            plan,
            settings,
            tunnel_command,
            previous,
            stop_rx,
            events,
            control.clone(),
        ));
        Self { stop: stop_tx, task, control }
    }

    /// Disconnects everyone from the relay (empties all rooms) but keeps it and the tunnel up,
    /// so the next room starts clean. Takes effect before this call returns.
    pub(crate) fn reset(&self) {
        let control = self.control.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(control) = control.as_ref() {
            control.close_all_connections();
        }
    }

    /// Asks the task to tear everything down; the returned handle ends when that is done.
    pub fn stop(self) -> JoinHandle<()> {
        let _ = self.stop.send(());
        self.task
    }
}

async fn run(
    plan: EmbeddedPlan,
    settings: EmbeddedSettings,
    tunnel_command: Option<PathBuf>,
    previous: Option<JoinHandle<()>>,
    mut stop: oneshot::Receiver<()>,
    events: Events,
    control_slot: Arc<Mutex<Option<RelayControl>>>,
) {
    events.send(Event::Stage(EmbeddedStage::Relay)).await;
    if let Some(previous) = previous {
        let _ = tokio::time::timeout(PREVIOUS_STOP_WAIT, previous).await;
    }
    let tunnel_command = tunnel_command.filter(|_| plan.tunnel);
    // A tunnel keeps the relay private to this PC; otherwise it is open to the network.
    let bind_ip =
        if tunnel_command.is_some() { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED };
    let bind = SocketAddr::new(bind_ip.into(), settings.port);
    let relay = match relay::start_controlled(bind, relay::RelayConfig::default()).await {
        Ok((relay, control)) => {
            *control_slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(control);
            relay
        }
        Err(err) => {
            tracing::info!("cannot start the embedded relay: {err:#}");
            events.send(Event::Failed("relay_bind_failed".to_string())).await;
            return;
        }
    };
    let port = relay.addr().port();
    let connect_url = format!("ws://127.0.0.1:{port}/room");
    tracing::debug!(
        "embedded relay bound to {bind_ip}:{port} (tunnel: {})",
        tunnel_command.is_some()
    );

    let mut tunnel = None;
    let (invite_url, scope) = if let Some(command) = tunnel_command {
        let args = settings.args_for(port);
        tracing::debug!("stage: tunnel (relay port {port})");
        events.send(Event::Stage(EmbeddedStage::Tunnel)).await;
        match start_tunnel(&command, &args, &settings, &events, &mut stop).await {
            Ok((child, host)) => {
                tunnel = Some(child);
                (format!("wss://{host}/room"), InviteScope::Tunnel)
            }
            Err(err) => {
                relay.shutdown().await;
                match err {
                    TunnelError::Failed => {
                        events.send(Event::Failed("tunnel_failed".to_string())).await;
                    }
                    TunnelError::RateLimited => {
                        events.send(Event::Failed("tunnel_rate_limited".to_string())).await;
                    }
                    TunnelError::Stopped => {}
                }
                return;
            }
        }
    } else if let Some(public_url) = plan.public_url {
        (public_url, InviteScope::Public)
    } else {
        let host = lan_ip().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let host = match host {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
        };
        (format!("ws://{host}:{port}/room"), InviteScope::Lan)
    };

    events.send(Event::Ready { connect_url, invite_url, scope }).await;
    // Runs until told to stop (or the owner is gone) or the tunnel program ends.
    let mut tunnel = tunnel;
    let died = async {
        match tunnel.as_mut() {
            Some(tunnel) => {
                let _ = tunnel.child.wait().await;
            }
            None => std::future::pending::<()>().await,
        }
    };
    let tunnel_died = tokio::select! {
        _ = &mut stop => false,
        () = died => true,
    };
    if let Some(tunnel) = tunnel {
        tunnel.stop().await;
    }
    relay.shutdown().await;
    if tunnel_died {
        tracing::info!("the tunnel program ended");
        events.send(Event::Closed).await;
    }
}

/// One connection attempt to a tunnel address (used to re-check an old endpoint).
pub(crate) async fn probe_once(invite_url: &str) -> bool {
    let attempt =
        tokio::time::timeout(PROBE_ATTEMPT_TIMEOUT, crate::server::connect_relay(invite_url));
    match attempt.await {
        Ok(Ok(mut socket)) => {
            let _ = tokio::time::timeout(Duration::from_secs(1), socket.close(None)).await;
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::is_rate_limit_line;

    #[test]
    fn rate_limit_lines_are_recognised() {
        for line in [
            "quick tunnel provisioning failed with status 429",
            "quick tunnel provisioning failed with status 429: [10000] Tunnelstore request failed",
            "ERR failed to request quick Tunnel: 429 Too Many Requests",
            "2026-11-24T15:46:35Z ERR Provisioning failed: HTTP 429",
        ] {
            assert!(is_rate_limit_line(line), "{line}");
        }
        for line in [
            "INF Requesting new quick Tunnel on trycloudflare.com...",
            "INF Registered tunnel connection connIndex=0 port 4290",
            "quick tunnel provisioning failed with status 500",
            "",
        ] {
            assert!(!is_rate_limit_line(line), "{line}");
        }
    }
}
