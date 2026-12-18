//! P13 to P20 and P28, P28b of docs/battle-public-relay.md section 13: the tool's use of the
//! public relay (list, creating and joining, fallbacks, the check at start-up, the update
//! notice), the BOM of `bms-battle.json`, and the Ping sent to a relay while connected.
//! The tunnel is the Python stand-in of tests/common/tunnel.rs; cloudflared is never started.

mod common;

use bms_battle::ServerHandle;
use bms_battle::config::Config;
use bms_battle::relay::{self, PublicConfig, RelayConfig};
use bms_battle::server::{self, AppOptions};
use common::tunnel::{
    LONG, STAND_IN_LOG, TempDir, python, read_pids, stand_in_options, wait_for_pids,
};
use common::{FakeBmz, Ui, chart, phase};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

const SHORT: Duration = Duration::from_secs(5);

/// Options of a tool that uses `relays` as its public list, with the tunnel and the embedded
/// relay kept out of the way (no cloudflared, the embedded relay on a free port).
fn tool_options(relays: Vec<String>) -> AppOptions {
    let mut options = AppOptions::new(0);
    options.public_relays = relays;
    options.embedded_relay_port = 0;
    options.tunnel_probe = false;
    options.config.tunnel = "off".to_string();
    options
}

async fn start_tool(options: AppOptions) -> (ServerHandle, Ui) {
    let handle = server::start_app(options).await.expect("start tool");
    let ui = Ui::connect(handle.addr().port()).await;
    (handle, ui)
}

/// The address of a port where nothing listens (the port was free a moment ago).
fn dead_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    format!("ws://127.0.0.1:{port}/room")
}

/// A public relay on a free port with a temporary data folder. `info` is the info file.
async fn live_relay(
    dir: &Path,
    info: Option<&str>,
    f: impl FnOnce(&mut PublicConfig),
) -> (ServerHandle, String) {
    std::fs::create_dir_all(dir).expect("relay dir");
    let mut cfg = PublicConfig::new(dir.to_path_buf());
    if let Some(text) = info {
        let path = dir.join("info.json");
        std::fs::write(&path, text).expect("info file");
        cfg.info_file = Some(path);
    }
    f(&mut cfg);
    let (handle, _) =
        relay::start_public("127.0.0.1:0".parse().expect("addr"), RelayConfig::default(), cfg)
            .await
            .expect("start public relay");
    let url = format!("ws://{}/room", handle.addr());
    (handle, url)
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bmz-tool-{name}-{}-{:x}",
        std::process::id(),
        bms_battle::random_u64()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn public_state(state: &Value) -> &str {
    state["public_relay"]["state"].as_str().unwrap_or("")
}

/// Host creates a room with no `relay_url`; returns the code once it is shown.
async fn create_room(ui: &mut Ui) -> String {
    ui.send(json!({"type": "create_room"})).await;
    let state = ui.wait_for_within(LONG, "room code", |s| s["room"]["code"].is_string()).await;
    state["room"]["code"].as_str().expect("code").to_string()
}

// ----- P13 ------------------------------------------------------------------------------------

/// P13: an empty public list: the state is "off", reports are unavailable, nothing is probed,
/// and a room is created the way it was before (LAN invite).
#[tokio::test]
async fn p13_empty_public_list_keeps_the_old_behaviour() {
    let (handle, mut ui) = start_tool(tool_options(Vec::new())).await;
    assert_eq!(public_state(&ui.state), "off");
    assert_eq!(ui.state["public_relay"]["notice"], "");
    assert!(ui.state["public_relay"]["update"].is_null());
    assert_eq!(ui.state["reports"]["available"], false);
    assert_eq!(ui.state["prewarm"]["state"], "off");

    ui.send(json!({"type": "create_room"})).await;
    let state = ui.wait_for("room", |s| s["room"]["invite"].is_string()).await;
    assert_eq!(state["room"]["invite_scope"], "lan", "the old method is used");
    assert_eq!(public_state(&state), "off");
    handle.shutdown().await;
}

// ----- P14 ------------------------------------------------------------------------------------

/// P14: with a live public relay, the invite is the six-letter room code with the scope
/// "public_relay"; neither the embedded relay nor the tunnel is started (no tunnel child).
#[tokio::test]
async fn p14_live_relay_gives_a_six_letter_code_and_starts_no_tunnel() {
    let Some(py) = python("P14") else { return };
    let dir = TempDir::new("p14");
    let script = dir.script("stand_in.py", STAND_IN_LOG);
    let log = dir.path("pids.log");
    let (relay, url) = live_relay(&dir.path("relay"), None, |_| {}).await;
    let mut options = stand_in_options(&py, &script, &log, &[]);
    options.public_relays = vec![url];
    options.config.tunnel = "auto".to_string();
    let (handle, mut ui) = start_tool(options).await;
    ui.wait_for_within(LONG, "public relay ok", |s| public_state(s) == "ok").await;

    let code = create_room(&mut ui).await;
    assert_eq!(code.len(), 6, "room code {code}");
    let state = ui.state.clone();
    assert_eq!(state["room"]["invite"], code.as_str());
    assert_eq!(state["room"]["invite_scope"], "public_relay");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(read_pids(&log).is_empty(), "no tunnel child was started: {:?}", read_pids(&log));

    handle.shutdown().await;
    relay.shutdown().await;
}

// ----- P15 ------------------------------------------------------------------------------------

/// P15: a second tool joins with the six letters only, and one round plays to the end.
#[tokio::test]
async fn p15_second_tool_joins_with_six_letters_and_a_round_finishes() {
    let dir = temp_dir("p15");
    let (relay, url) = live_relay(&dir, None, |_| {}).await;
    let (host, mut host_ui) = start_tool(tool_options(vec![url.clone()])).await;
    let (guest, mut guest_ui) = start_tool(tool_options(vec![url])).await;
    let mut host_bmz = FakeBmz::connect(host.addr().port()).await;
    let mut guest_bmz = FakeBmz::connect(guest.addr().port()).await;
    host_bmz.open_select(Some(chart())).await;
    guest_bmz.open_select(Some(chart())).await;
    host_ui.send(json!({"type": "set_config", "auto_flow": false, "name": "hostp15"})).await;
    guest_ui.send(json!({"type": "set_config", "auto_flow": false, "name": "guestp15"})).await;

    let code = create_room(&mut host_ui).await;
    assert_eq!(code.len(), 6);
    guest_ui.send(json!({"type": "join_room", "code": code})).await;
    host_ui.wait_for("guest in room", |s| s["room"]["peer"].is_object()).await;
    guest_ui.wait_for("host in room", |s| s["room"]["peer"].is_object()).await;

    host_ui.wait_for("candidate", |s| s["room"]["candidate"]["sha256"].is_string()).await;
    host_ui.send(json!({"type": "propose"})).await;
    host_ui.wait_for("proposed", |s| phase(s) == "proposed").await;
    host_bmz.answer_query(true).await;
    guest_bmz.answer_query(true).await;
    host_ui.wait_for("confirm", |s| phase(s) == "confirm").await;
    guest_ui.wait_for("confirm", |s| phase(s) == "confirm").await;
    host_ui.send(json!({"type": "ready", "ready": true})).await;
    guest_ui.send(json!({"type": "ready", "ready": true})).await;
    host_bmz.play_out(1, &[0, 0, 1, 2]).await;
    guest_bmz.play_out(1, &[0, 1, 2, 3]).await;
    host_ui.wait_for("finished on host", |s| phase(s) == "finished").await;
    guest_ui.wait_for("finished on guest", |s| phase(s) == "finished").await;

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(dir);
}

// ----- P16 ------------------------------------------------------------------------------------

/// P16: the public relay in the list is stopped: the room is made by the other method and the
/// state says "unreachable".
#[tokio::test]
async fn p16_unreachable_list_falls_back_to_the_other_method() {
    let (handle, mut ui) = start_tool(tool_options(vec![dead_url()])).await;
    ui.wait_for_within(SHORT, "unreachable", |s| public_state(s) == "unreachable").await;
    ui.send(json!({"type": "create_room"})).await;
    let state = ui.wait_for("room", |s| s["room"]["code"].is_string()).await;
    assert_eq!(state["room"]["invite_scope"], "lan");
    assert_eq!(public_state(&state), "unreachable");
    handle.shutdown().await;
}

// ----- P17 ------------------------------------------------------------------------------------

/// P17: the first relay of the list is stopped, the second is alive: both sides use the second.
#[tokio::test]
async fn p17_second_relay_of_the_list_is_used_by_both_sides() {
    let dir = temp_dir("p17");
    let (relay, url) = live_relay(&dir, None, |_| {}).await;
    let (host, mut host_ui) = start_tool(tool_options(vec![dead_url(), url.clone()])).await;
    host_ui.wait_for_within(LONG, "public relay ok", |s| public_state(s) == "ok").await;
    let code = create_room(&mut host_ui).await;
    assert_eq!(host_ui.state["room"]["invite_scope"], "public_relay");

    let (guest, mut guest_ui) = start_tool(tool_options(vec![dead_url(), url])).await;
    guest_ui.send(json!({"type": "join_room", "code": code})).await;
    guest_ui.wait_for("guest in room", |s| s["room"]["peer"].is_object()).await;
    host_ui.wait_for("host sees guest", |s| s["room"]["peer"].is_object()).await;

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(dir);
}

// ----- P18 ------------------------------------------------------------------------------------

/// P18: `client_too_old` from the relay moves to the other method and sets "too_old".
#[tokio::test]
async fn p18_too_old_moves_to_the_other_method() {
    let dir = temp_dir("p18-old");
    let (relay, url) = live_relay(&dir, Some(r#"{"min_build":99}"#), |_| {}).await;
    let (handle, mut ui) = start_tool(tool_options(vec![url])).await;
    ui.wait_for_within(LONG, "too_old", |s| public_state(s) == "too_old").await;
    ui.send(json!({"type": "create_room"})).await;
    let state = ui.wait_for("room", |s| s["room"]["code"].is_string()).await;
    assert_eq!(state["room"]["invite_scope"], "lan");
    assert_eq!(public_state(&state), "too_old");
    handle.shutdown().await;
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(dir);
}

/// P18: `rate_limited` is shown as a failure and does not move to the other method.
#[tokio::test]
async fn p18_rate_limited_is_shown_and_does_not_fall_back() {
    let dir = temp_dir("p18-rate");
    let (relay, url) = live_relay(&dir, None, |cfg| cfg.limits.creates = 0).await;
    let (handle, mut ui) = start_tool(tool_options(vec![url])).await;
    ui.wait_for_within(LONG, "public relay ok", |s| public_state(s) == "ok").await;
    ui.send(json!({"type": "create_room"})).await;
    let state = ui.wait_for("relay error", |s| s["relay_error"].is_string()).await;
    assert_eq!(state["relay_error"], "rate_limited");
    assert!(state["room"]["code"].is_null(), "no room was made: {}", state["room"]);
    assert_eq!(public_state(&state), "ok", "the list is still good");
    handle.shutdown().await;
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(dir);
}

/// P18: `server_full` is shown as a failure and does not move to the other method.
#[tokio::test]
async fn p18_server_full_is_shown_and_does_not_fall_back() {
    let dir = temp_dir("p18-full");
    let (relay, url) = live_relay(&dir, None, |cfg| cfg.limits.max_rooms = 0).await;
    let (handle, mut ui) = start_tool(tool_options(vec![url])).await;
    ui.wait_for_within(LONG, "public relay ok", |s| public_state(s) == "ok").await;
    ui.send(json!({"type": "create_room"})).await;
    let state = ui.wait_for("relay error", |s| s["relay_error"].is_string()).await;
    assert_eq!(state["relay_error"], "server_full");
    assert!(state["room"]["code"].is_null(), "no room was made: {}", state["room"]);
    handle.shutdown().await;
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(dir);
}

// ----- P19 ------------------------------------------------------------------------------------

/// P19: a live relay at start-up: no tunnel is prepared (prewarm stays "off", no child).
#[tokio::test]
async fn p19_ok_at_startup_prepares_no_tunnel() {
    let Some(py) = python("P19a") else { return };
    let dir = TempDir::new("p19a");
    let script = dir.script("stand_in.py", STAND_IN_LOG);
    let log = dir.path("pids.log");
    let (relay, url) = live_relay(&dir.path("relay"), None, |_| {}).await;
    let mut options = stand_in_options(&py, &script, &log, &[]);
    options.public_relays = vec![url];
    let (handle, mut ui) = start_tool(options).await;
    ui.wait_for_within(LONG, "public relay ok", |s| public_state(s) == "ok").await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(ui.state["prewarm"]["state"], "off");
    assert!(read_pids(&log).is_empty(), "no tunnel child: {:?}", read_pids(&log));
    handle.shutdown().await;
    relay.shutdown().await;
}

/// P19: an unreachable list at start-up prepares the tunnel as before.
#[tokio::test]
async fn p19_unreachable_at_startup_prepares_the_tunnel() {
    let Some(py) = python("P19b") else { return };
    let dir = TempDir::new("p19b");
    let script = dir.script("stand_in.py", STAND_IN_LOG);
    let log = dir.path("pids.log");
    let mut options = stand_in_options(&py, &script, &log, &[]);
    options.public_relays = vec![dead_url()];
    let (handle, mut ui) = start_tool(options).await;
    ui.wait_for_within(LONG, "unreachable", |s| public_state(s) == "unreachable").await;
    wait_for_pids(&log, 1).await;
    ui.wait_for_within(LONG, "prewarm ready", |s| s["prewarm"]["state"] == "ready").await;
    handle.shutdown().await;
}

// ----- P20 ------------------------------------------------------------------------------------

/// P20: a newer build gives `update` with an https download address; a non-https address is
/// shown as empty; the notice is passed on.
#[tokio::test]
async fn p20_update_and_notice_follow_the_relay_info() {
    let dir = temp_dir("p20-up");
    let info = r#"{"min_build":1,"latest_build":2,"download_url":"https://example.com/bms-battle","notice":"Maintenance on Sunday"}"#;
    let (relay, url) = live_relay(&dir, Some(info), |_| {}).await;
    let (handle, mut ui) = start_tool(tool_options(vec![url])).await;
    let state =
        ui.wait_for_within(LONG, "update", |s| s["public_relay"]["update"].is_object()).await;
    assert_eq!(state["public_relay"]["update"]["latest_build"], 2);
    assert_eq!(state["public_relay"]["update"]["download_url"], "https://example.com/bms-battle");
    assert_eq!(state["public_relay"]["notice"], "Maintenance on Sunday");
    handle.shutdown().await;
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);

    let dir = temp_dir("p20-http");
    let info = r#"{"min_build":1,"latest_build":2,"download_url":"http://example.com/plain"}"#;
    let (relay, url) = live_relay(&dir, Some(info), |_| {}).await;
    let (handle, mut ui) = start_tool(tool_options(vec![url])).await;
    let state =
        ui.wait_for_within(LONG, "update", |s| s["public_relay"]["update"].is_object()).await;
    assert_eq!(state["public_relay"]["update"]["download_url"], "", "http:// is not shown");
    handle.shutdown().await;
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(dir);

    let dir = temp_dir("p20-same");
    let info = r#"{"min_build":1,"latest_build":1}"#;
    let (relay, url) = live_relay(&dir, Some(info), |_| {}).await;
    let (handle, mut ui) = start_tool(tool_options(vec![url])).await;
    ui.wait_for_within(LONG, "public relay ok", |s| public_state(s) == "ok").await;
    assert!(ui.state["public_relay"]["update"].is_null(), "the same build gives no update");
    handle.shutdown().await;
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(dir);
}

// ----- P28 ------------------------------------------------------------------------------------

/// P28: a `bms-battle.json` that starts with a byte order mark is read, not replaced by the
/// defaults.
#[test]
fn p28_bom_config_is_read() {
    let dir = temp_dir("p28");
    let path = dir.join("bms-battle.json");
    let text =
        format!("{}{}", '\u{feff}', r#"{"name":"bomtester","public_relay":false,"reports":"on"}"#);
    std::fs::write(&path, text.as_bytes()).expect("write config");
    let config = Config::load(&path);
    assert_eq!(config.name, "bomtester", "the BOM is removed before reading");
    assert!(!config.public_relay);
    assert_eq!(config.reports, "on");
    let _ = std::fs::remove_dir_all(dir);
}

// ----- P28b -----------------------------------------------------------------------------------

/// P28b: while connected to a relay, the tool sends a Ping every interval (here 100 ms).
#[tokio::test]
async fn p28b_tool_pings_the_relay_while_connected() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("ws://{}/room", listener.local_addr().expect("addr"));
    let pings = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = pings.clone();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut ws = tokio_tungstenite::accept_async(stream).await.expect("handshake");
        while let Some(Ok(message)) = ws.next().await {
            match message {
                Message::Ping(_) => {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                Message::Text(text) if text.contains("\"create\"") => {
                    use futures_util::SinkExt;
                    let reply = json!({"type": "created", "room": "K7M2QX"}).to_string();
                    let _ = ws.send(Message::Text(reply)).await;
                }
                _ => {}
            }
        }
    });
    let mut options = AppOptions::new(0);
    options.relay_ping_interval = Duration::from_millis(100);
    let (handle, mut ui) = start_tool(options).await;
    ui.send(json!({"type": "set_config", "relay_url": url})).await;
    ui.send(json!({"type": "create_room"})).await;
    ui.wait_for("room", |s| s["room"]["code"] == "K7M2QX").await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let seen = pings.load(std::sync::atomic::Ordering::SeqCst);
    assert!(seen >= 5, "pings seen in one second with a 100 ms interval: {seen}");
    handle.shutdown().await;
}
