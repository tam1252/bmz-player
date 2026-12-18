//! Easy connect (docs/battle.md 12.6, C1-C8): invite parsing, the embedded relay without a
//! configured relay URL, the public address, the tunnel (with a Python stand-in for cloudflared),
//! and the port release after leaving a room.
//!
//! Tunnel tests need a Python interpreter (`PYTHON` env var, else `where python` / `which python`).
//! Without one they print a SKIP line and return.
//! Child processes are checked and killed by PID only (never by image name).

mod common;

use bms_battle::config::is_ws_url;
use bms_battle::embedded::find_tunnel_host;
use bms_battle::server::{self, AppOptions};
use bms_battle::session::{JoinTarget, SessionParams, parse_join_input};
use common::*;
use serde_json::{Value, json};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Upper bound for every wait that depends on another process or the embedded relay.
const LONG: Duration = Duration::from_secs(20);
/// Polling interval for file and process checks.
const POLL: Duration = Duration::from_millis(100);

/// Judge codes of the round played in C3 (EX: host 5, guest 3).
const CODES_HOST: [u8; 4] = [0, 0, 1, 2];
const CODES_GUEST: [u8; 4] = [0, 1, 2, 3];

const TUNNEL_HOST: &str = "abc-def.trycloudflare.com";

/// Stand-in tunnel: writes its PID and the arguments it got, prints a cloudflared-like line with
/// the tunnel URL to stderr, then sleeps. argv: script, PID file, extra arguments.
const STAND_IN_TUNNEL_OK: &str = r#"
import os, sys, time
pid_path = sys.argv[1]
with open(pid_path + ".args", "w") as f:
    f.write("\n".join(sys.argv[2:]))
with open(pid_path, "w") as f:
    f.write(str(os.getpid()))
sys.stderr.write("INF |  Your quick Tunnel has been created! Visit it at https://abc-def.trycloudflare.com\n")
sys.stderr.flush()
time.sleep(600)
"#;

/// Stand-in tunnel that never prints an address. argv: script, PID file.
const STAND_IN_TUNNEL_SILENT: &str = r#"
import os, sys, time
with open(sys.argv[1], "w") as f:
    f.write(str(os.getpid()))
time.sleep(600)
"#;

/// Stand-in tunnel that fails at once, printing only the API endpoint (not a tunnel URL).
const STAND_IN_TUNNEL_EXIT: &str = r#"
import sys
sys.stderr.write("ERR failed to request quick Tunnel: https://api.trycloudflare.com/tunnel\n")
sys.stderr.flush()
sys.exit(3)
"#;

/// Stand-in tunnel for C7: writes a marker file if it is ever started. argv: script, marker.
const STAND_IN_MARKER: &str = r#"
import sys, time
with open(sys.argv[1], "w") as f:
    f.write("started")
time.sleep(600)
"#;

// ---------------------------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------------------------

/// Options for the tests: tunnel off, embedded relay on a free port, 200 ms countdown.
fn base_options() -> AppOptions {
    let mut options = AppOptions::new(0);
    options.session = SessionParams { go_delay_ms: 200, ..SessionParams::default() };
    options.config.tunnel = "off".to_string();
    options.embedded_relay_port = 0;
    options
}

/// Options with a tunnel stand-in (`python` runs `args`) and a given tunnel timeout.
fn stand_in_options(python: &Path, args: Vec<String>, tunnel_timeout: Duration) -> AppOptions {
    let mut options = base_options();
    options.config.tunnel = "auto".to_string();
    options.tunnel_command = Some(python.to_path_buf());
    options.tunnel_args = Some(args);
    options.tunnel_timeout = tunnel_timeout;
    // The stand-in has no real tunnel to probe; the readiness probe would never succeed.
    options.tunnel_probe = false;
    options
}

async fn start_app(options: AppOptions) -> App {
    let server = server::start_app(options).await.expect("start app");
    let port = server.addr().port();
    let ui = Ui::connect(port).await;
    let bmz = FakeBmz::connect(port).await;
    App { server, ui, bmz }
}

/// A free TCP port on 127.0.0.1 (found by binding port 0 and closing it again).
fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind port 0");
    listener.local_addr().expect("local addr").port()
}

/// A temporary directory unique to this test run; removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).expect("clock").as_nanos();
        let dir =
            std::env::temp_dir().join(format!("bmz-easy-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        TempDir(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.path(name);
        std::fs::write(&path, body).expect("write stand-in script");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A working Python interpreter: `PYTHON`, else the first `python` / `python3` on the PATH that
/// runs. `None` (and a SKIP line) when there is none.
fn python(test: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("PYTHON") {
        candidates.push(PathBuf::from(path));
    }
    let finder = if cfg!(windows) { "where" } else { "which" };
    for name in ["python", "python3"] {
        if let Ok(out) = Command::new(finder).arg(name).output() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let line = line.trim();
                if !line.is_empty() {
                    candidates.push(PathBuf::from(line));
                }
            }
        }
    }
    let found = candidates.into_iter().find(|candidate| {
        Command::new(candidate)
            .args(["-c", "import sys"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    });
    if found.is_none() {
        eprintln!("SKIP {test}: no working Python interpreter (set PYTHON or put python on PATH)");
    }
    found
}

/// Whether the process with this PID exists. Checks the PID only, never the image name.
fn process_alive(pid: u32) -> bool {
    if cfg!(windows) {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .stdin(Stdio::null())
            .output()
            .expect("run tasklist");
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    } else {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

/// Waits (async, so the runtime keeps running the kill) until the process is gone.
async fn wait_until_gone(pid: u32, what: &str) {
    let deadline = Instant::now() + LONG;
    while process_alive(pid) {
        assert!(Instant::now() < deadline, "{what}: process {pid} still alive after {LONG:?}");
        tokio::time::sleep(POLL).await;
    }
}

/// The PID a stand-in wrote to `path` (waits for the file to appear and hold a number).
async fn read_pid(path: &Path) -> u32 {
    let deadline = Instant::now() + LONG;
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        assert!(Instant::now() < deadline, "stand-in did not write its PID to {}", path.display());
        tokio::time::sleep(POLL).await;
    }
}

/// Rewrites `ws://<host>:<port>/room#CODE` to `ws://127.0.0.1:<port>/room#CODE`.
fn loopback_invite(invite: &str) -> String {
    let rest = invite.strip_prefix("ws://").expect("ws:// invite");
    let slash = rest.find('/').expect("path in invite");
    let (_, port) = rest[..slash].rsplit_once(':').expect("port in invite");
    format!("ws://127.0.0.1:{port}{}", &rest[slash..])
}

fn invite_of(state: &Value) -> String {
    state["room"]["invite"].as_str().expect("room.invite").to_string()
}

fn code_of(state: &Value) -> String {
    state["room"]["code"].as_str().expect("room.code").to_string()
}

/// Plays one round from propose to `finished` on both apps (the host picks, as in round 1 of
/// tests/round_e2e.rs). Both apps must already have `open_select(Some(chart()))` and be in a room.
async fn play_round_one(host: &mut App, guest: &mut App) {
    host.ui
        .wait_for("host sees candidate", |s| {
            s["room"]["candidate"]["sha256"] == chart().sha256.as_str()
        })
        .await;
    host.ui.send(json!({"type": "propose"})).await;
    host.ui.wait_for("host proposed", |s| phase(s) == "proposed").await;
    host.bmz.answer_query(true).await;
    guest.bmz.answer_query(true).await;
    host.ui.wait_for("host confirm", |s| phase(s) == "confirm").await;
    guest.ui.wait_for("guest confirm", |s| phase(s) == "confirm").await;
    host.ui.send(json!({"type": "ready", "ready": true})).await;
    guest.ui.send(json!({"type": "ready", "ready": true})).await;
    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    host.bmz.play_body(1, &CODES_HOST).await;
    guest.bmz.play_body(1, &CODES_GUEST).await;
    host.ui.wait_for("host finished", |s| phase(s) == "finished").await;
    guest.ui.wait_for("guest finished", |s| phase(s) == "finished").await;
}

// ---------------------------------------------------------------------------------------------
// C1: invite parsing and tunnel host detection
// ---------------------------------------------------------------------------------------------

#[test]
fn c1_parse_join_input_accepts_invites_and_bare_codes() {
    let url = "wss://example-words.trycloudflare.com/room";
    let invite = |u: &str, c: &str| JoinTarget::Invite { url: u.to_string(), code: c.to_string() };

    assert_eq!(parse_join_input(&format!("{url}#K7M2QX")), Some(invite(url, "K7M2QX")));
    assert_eq!(parse_join_input(&format!("  {url}#K7M2QX \t\n")), Some(invite(url, "K7M2QX")));
    assert_eq!(parse_join_input(&format!("{url}#k7m2qx")), Some(invite(url, "K7M2QX")));
    assert_eq!(
        parse_join_input("ws://192.168.1.10:39080/room#K7M2QX"),
        Some(invite("ws://192.168.1.10:39080/room", "K7M2QX"))
    );
    assert_eq!(parse_join_input("K7M2QX"), Some(JoinTarget::Code("K7M2QX".to_string())));
    assert_eq!(parse_join_input("  k7m2qx  "), Some(JoinTarget::Code("K7M2QX".to_string())));
}

#[test]
fn c1_parse_join_input_rejects_malformed_input() {
    let mut cases: Vec<String> = [
        "http://example.com/room#K7M2QX",
        "https://example.com/room#K7M2QX",
        "",
        "   ",
        "\t\r\n ",
        "wss://example-words.trycloudflare.com/room#",
        "wss://example-words.trycloudflare.com/room#K7M2Q",
        "wss://example-words.trycloudflare.com/room#K7M2QXY",
        "wss://x.example/room#K7M2Q!",
        "K7M2Q",
        "K7M2QXY",
        "K7M 2QX",
        "ws://exa mple.com/room#K7M2QX",
        "ws://example.com/ro\tom#K7M2QX",
        "ws://example.com/room\u{7}#K7M2QX",
        "ws://example.com/room#K7M2QX\u{0}",
        "ws://#K7M2QX",
        "#K7M2QX",
        "ws://example.com/room",
        "ws://a/room#K7M2QX#K7M2QX",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    cases.push(format!("ws://{}/room#K7M2QX", "a".repeat(10_000)));
    cases.push("x".repeat(10_000));

    for case in &cases {
        let shown: String = case.chars().take(60).collect();
        assert!(
            parse_join_input(case).is_none(),
            "input {shown:?} (len {}) must be rejected, got {:?}",
            case.len(),
            parse_join_input(case)
        );
    }
}

#[test]
fn c1_is_ws_url_accepts_only_ws_schemes_without_spaces_or_hash() {
    assert!(is_ws_url("ws://192.168.1.10:39080/room"));
    assert!(is_ws_url("wss://example-words.trycloudflare.com/room"));
    assert!(!is_ws_url("http://example.com/room"));
    assert!(!is_ws_url("ws://"));
    assert!(!is_ws_url("wss://"));
    assert!(!is_ws_url("ws://a b/room"));
    assert!(!is_ws_url("ws://a/room#x"));
}

#[test]
fn c1_find_tunnel_host_picks_the_quick_tunnel_out_of_a_log_line() {
    let log = "2026-11-24T10:00:00Z INF |  Your quick Tunnel has been created! Visit it at \
               (it is ready to receive traffic):\n\
               2026-11-24T10:00:00Z INF |  https://abc-def.trycloudflare.com  \n";
    assert_eq!(find_tunnel_host(log).as_deref(), Some(TUNNEL_HOST));
}

#[test]
fn c1_find_tunnel_host_ignores_the_api_endpoint_and_unrelated_hosts() {
    let api_error = "ERR failed to request quick Tunnel: https://api.trycloudflare.com/tunnel";
    assert_eq!(find_tunnel_host(api_error), None);

    let api_then_tunnel =
        "see https://api.trycloudflare.com/x then https://abc-def.trycloudflare.com";
    assert_eq!(find_tunnel_host(api_then_tunnel).as_deref(), Some(TUNNEL_HOST));

    let unrelated =
        "https://github.com/cloudflare/cloudflared https://example.com trycloudflare.com";
    assert_eq!(find_tunnel_host(unrelated), None);
    assert_eq!(find_tunnel_host("http://abc-def.trycloudflare.com"), None);
}

// ---------------------------------------------------------------------------------------------
// C2: no relay URL, no tunnel, no public URL -> embedded relay with a LAN invite
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn c2_create_without_relay_url_starts_embedded_relay_with_lan_invite() {
    let mut app = start_app(base_options()).await;
    app.ui
        .send(json!({"type": "set_config", "name": "host", "relay_url": "", "tunnel": "off"}))
        .await;
    app.ui.send(json!({"type": "create_room"})).await;

    let state = app
        .ui
        .wait_for_within(LONG, "room with invite and connected relay", |s| {
            s["room"]["invite"].is_string() && s["relay"] == "connected"
        })
        .await;
    let code = code_of(&state);
    let invite = invite_of(&state);
    assert_eq!(state["room"]["invite_scope"], "lan", "invite_scope");
    assert!(invite.starts_with("ws://"), "invite must start with ws://: {invite}");
    assert!(invite.ends_with(&format!("#{code}")), "invite must end with #{code}: {invite}");
    assert!(state["relay_error"].is_null(), "relay_error: {}", state["relay_error"]);

    app.shutdown().await;
}

// ---------------------------------------------------------------------------------------------
// C3: the LAN invite with 127.0.0.1 instead of the host; a second app joins; a round finishes
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn c3_loopback_invite_joins_and_a_round_finishes_and_guest_relay_url_is_unchanged() {
    let dir = TempDir::new("c3");
    let guest_config = dir.path("guest.json");
    let mut host = start_app(base_options()).await;
    let mut guest_options = base_options();
    guest_options.config_path = Some(guest_config.clone());
    let mut guest = start_app(guest_options).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;

    host.ui.send(json!({"type": "set_config", "name": "host"})).await;
    host.ui.send(json!({"type": "create_room"})).await;
    let host_state = host
        .ui
        .wait_for_within(LONG, "host invite", |s| {
            s["room"]["invite"].is_string() && s["relay"] == "connected"
        })
        .await;
    let invite = invite_of(&host_state);
    let loopback = loopback_invite(&invite);
    assert!(loopback.starts_with("ws://127.0.0.1:"), "loopback invite: {loopback}");
    assert!(loopback.ends_with(&format!("#{}", code_of(&host_state))), "loopback: {loopback}");

    guest.ui.send(json!({"type": "set_config", "name": "guest"})).await;
    guest.ui.send(json!({"type": "join_room", "code": loopback})).await;
    host.ui.wait_for_within(LONG, "guest joined", |s| s["room"]["peer"]["name"] == "guest").await;
    guest
        .ui
        .wait_for_within(LONG, "guest sees host", |s| s["room"]["peer"]["name"] == "host")
        .await;
    assert_eq!(guest.ui.state["room"]["invite_scope"], "relay", "guest invite_scope");

    play_round_one(&mut host, &mut guest).await;
    // EX: host 2+2+1+0 = 5, guest 2+1+0+0 = 3.
    assert_eq!(host.ui.state["room"]["history"][0]["me_ex"], 5);
    assert_eq!(host.ui.state["room"]["history"][0]["peer_ex"], 3);
    assert_eq!(guest.ui.state["room"]["history"][0]["me_ex"], 3);

    // The guest joined through a session-only URL: its saved relay_url stays empty.
    assert_eq!(guest.ui.state["config"]["relay_url"], "", "guest UiState relay_url");
    let saved: Value = serde_json::from_str(
        &std::fs::read_to_string(&guest_config).expect("guest config was saved by set_config"),
    )
    .expect("guest config is JSON");
    assert_eq!(saved["relay_url"], "", "guest saved relay_url");

    host.shutdown().await;
    guest.shutdown().await;
}

// ---------------------------------------------------------------------------------------------
// C4: public_url -> the invite starts with it
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn c4_public_url_becomes_the_invite_prefix_with_scope_public() {
    let public = "ws://203.0.113.10:39080/room";
    let mut app = start_app(base_options()).await;
    app.ui
        .send(json!({"type": "set_config", "name": "host", "tunnel": "off", "public_url": public}))
        .await;
    app.ui.wait_for("public_url saved in UiState", |s| s["config"]["public_url"] == public).await;
    app.ui.send(json!({"type": "create_room"})).await;

    let state = app
        .ui
        .wait_for_within(LONG, "room with public invite and connected relay", |s| {
            s["room"]["invite"].is_string() && s["relay"] == "connected"
        })
        .await;
    let code = code_of(&state);
    let invite = invite_of(&state);
    assert_eq!(state["room"]["invite_scope"], "public", "invite_scope");
    assert_eq!(invite, format!("{public}#{code}"), "invite");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------------------------
// C5: tunnel stand-in prints the URL; invite uses it; leaving kills the stand-in
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn c5_tunnel_url_becomes_the_invite_and_leaving_stops_the_tunnel_process() {
    let Some(python) = python("C5") else { return };
    let dir = TempDir::new("c5");
    let script = dir.script("stand_in_tunnel.py", STAND_IN_TUNNEL_OK);
    let pid_file = dir.path("tunnel.pid");
    let port = free_port();
    let mut options = stand_in_options(
        &python,
        vec![
            script.display().to_string(),
            pid_file.display().to_string(),
            "--port".to_string(),
            "{port}".to_string(),
        ],
        LONG,
    );
    options.embedded_relay_port = port;
    let mut app = start_app(options).await;

    app.ui.send(json!({"type": "create_room"})).await;
    let state = app
        .ui
        .wait_for_within(LONG, "room with tunnel invite and connected relay", |s| {
            s["room"]["invite"].is_string() && s["relay"] == "connected"
        })
        .await;
    let code = code_of(&state);
    assert_eq!(state["room"]["invite_scope"], "tunnel", "invite_scope");
    assert_eq!(
        invite_of(&state),
        format!("wss://{TUNNEL_HOST}/room#{code}"),
        "invite must use the tunnel host"
    );

    // The tunnel program got {port} replaced by the embedded relay's port.
    let args = std::fs::read_to_string(format!("{}.args", pid_file.display()))
        .expect("stand-in wrote its arguments");
    assert_eq!(args.lines().collect::<Vec<_>>(), ["--port", &port.to_string()], "tunnel args");

    let pid = read_pid(&pid_file).await;
    assert!(process_alive(pid), "stand-in {pid} must run while the room is open");

    app.ui.send(json!({"type": "leave_room"})).await;
    app.ui
        .wait_for_within(LONG, "left room", |s| s["room"].is_null() && s["relay"] == "idle")
        .await;
    wait_until_gone(pid, "tunnel process after leave_room").await;

    app.shutdown().await;
}

// ---------------------------------------------------------------------------------------------
// C6: a tunnel without an address fails with tunnel_failed; the stand-in is stopped
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn c6_silent_tunnel_fails_after_the_timeout_and_its_process_is_stopped() {
    let Some(python) = python("C6 (silent)") else { return };
    let dir = TempDir::new("c6a");
    let script = dir.script("stand_in_silent.py", STAND_IN_TUNNEL_SILENT);
    let pid_file = dir.path("silent.pid");
    // Short, but long enough for the interpreter to start and write its PID.
    let timeout = Duration::from_secs(3);
    let mut app = start_app(stand_in_options(
        &python,
        vec![script.display().to_string(), pid_file.display().to_string()],
        timeout,
    ))
    .await;

    app.ui.send(json!({"type": "create_room"})).await;
    let pid = read_pid(&pid_file).await;
    assert!(process_alive(pid), "silent stand-in {pid} must be running before the timeout");

    let state = app
        .ui
        .wait_for_within(LONG, "tunnel_failed", |s| s["relay_error"] == "tunnel_failed")
        .await;
    assert_eq!(state["relay"], "error", "relay state");
    assert!(state["room"].is_null(), "no room after tunnel_failed: {}", state["room"]);
    wait_until_gone(pid, "silent tunnel after tunnel_failed").await;

    app.shutdown().await;
}

#[tokio::test]
async fn c6_tunnel_that_exits_at_once_fails_with_tunnel_failed() {
    let Some(python) = python("C6 (exit)") else { return };
    let dir = TempDir::new("c6b");
    let script = dir.script("stand_in_exit.py", STAND_IN_TUNNEL_EXIT);
    // The default-length timeout: the failure must come from the exit, not from the timer.
    let mut app = start_app(stand_in_options(
        &python,
        vec![script.display().to_string()],
        Duration::from_secs(30),
    ))
    .await;

    let started = Instant::now();
    app.ui.send(json!({"type": "create_room"})).await;
    let state = app
        .ui
        .wait_for_within(Duration::from_secs(10), "tunnel_failed after early exit", |s| {
            s["relay_error"] == "tunnel_failed"
        })
        .await;
    assert!(started.elapsed() < Duration::from_secs(10), "failure must not wait for the timer");
    assert_eq!(state["relay"], "error", "relay state");
    assert!(state["room"].is_null(), "no room after tunnel_failed");
    assert!(!state["room"]["invite"].is_string(), "the API endpoint must not become an invite");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------------------------
// C7: a configured relay_url skips the embedded relay and the tunnel
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn c7_configured_relay_url_keeps_the_old_flow_and_starts_no_tunnel() {
    let Some(python) = python("C7") else { return };
    let dir = TempDir::new("c7");
    let script = dir.script("stand_in_marker.py", STAND_IN_MARKER);
    let marker = dir.path("started.marker");
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());

    let make = || {
        stand_in_options(
            &python,
            vec![script.display().to_string(), marker.display().to_string()],
            LONG,
        )
    };
    let mut host = start_app(make()).await;
    let mut guest = start_app(make()).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;

    let code = form_room(&mut host.ui, &mut guest.ui, &relay_url).await;
    let state = host.ui.state.clone();
    assert_eq!(state["room"]["invite_scope"], "relay", "invite_scope");
    assert_eq!(invite_of(&state), format!("{relay_url}#{code}"), "invite");
    assert_eq!(state["relay"], "connected");

    // Give a wrongly started tunnel time to show up, then check it never did.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!marker.exists(), "the tunnel program must not start when relay_url is set");

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

// ---------------------------------------------------------------------------------------------
// C8: leaving releases the embedded relay port; a new room can be created on the same port
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn c8_after_leaving_the_embedded_port_is_free_and_a_new_room_can_be_created() {
    let port = free_port();
    let mut options = base_options();
    options.embedded_relay_port = port;
    let mut app = start_app(options).await;
    app.ui.send(json!({"type": "set_config", "name": "host"})).await;

    app.ui.send(json!({"type": "create_room"})).await;
    let first = app
        .ui
        .wait_for_within(LONG, "first room", |s| {
            s["room"]["invite"].is_string() && s["relay"] == "connected"
        })
        .await;
    let first_code = code_of(&first);
    assert!(invite_of(&first).ends_with(&format!("#{first_code}")));

    app.ui.send(json!({"type": "leave_room"})).await;
    app.ui
        .wait_for_within(LONG, "left first room", |s| s["room"].is_null() && s["relay"] == "idle")
        .await;

    // The embedded relay must release its port (binding it again succeeds).
    let deadline = Instant::now() + LONG;
    loop {
        match TcpListener::bind(("0.0.0.0", port)) {
            Ok(listener) => {
                drop(listener);
                break;
            }
            Err(err) => {
                assert!(Instant::now() < deadline, "port {port} not released: {err}");
                tokio::time::sleep(POLL).await;
            }
        }
    }

    app.ui.send(json!({"type": "create_room"})).await;
    let second = app
        .ui
        .wait_for_within(LONG, "second room on the same port", |s| {
            s["relay"] == "error" || (s["room"]["invite"].is_string() && s["relay"] == "connected")
        })
        .await;
    assert_ne!(second["relay"], "error", "second room failed: {}", second["relay_error"]);
    let second_code = code_of(&second);
    assert_ne!(second_code, first_code, "a new room gets a new code");
    assert!(invite_of(&second).ends_with(&format!("#{second_code}")));

    app.shutdown().await;
}
