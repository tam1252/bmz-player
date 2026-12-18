//! E1-E8 (docs/battle.md 12.9): preparing the embedded relay and the tunnel at startup
//! (`prewarm`). The tunnel is a Python stand-in (tests/common/tunnel.rs); the real cloudflared is
//! never started. Child processes are checked by PID only. Needs a Python interpreter; without
//! one each test prints a SKIP line and returns.

mod common;

use bms_battle::ServerHandle;
use bms_battle::server::{self, AppOptions};
use common::tunnel::*;
use common::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

async fn start_ui(options: AppOptions) -> (ServerHandle, Ui) {
    let server = server::start_app(options).await.expect("start app");
    let ui = Ui::connect(server.addr().port()).await;
    (server, ui)
}

/// Reads `ui` until `pred` holds for its latest state; returns every state seen meanwhile.
async fn watch_until(
    ui: &mut Ui,
    limit: Duration,
    what: &str,
    pred: impl Fn(&Value) -> bool,
) -> Vec<Value> {
    let deadline = Instant::now() + limit;
    let mut seen = Vec::new();
    loop {
        if pred(&ui.state) {
            return seen;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}; last: {}", ui.state);
        seen.extend(ui.observe(Duration::from_millis(50)).await);
    }
}

fn prewarm_state(state: &Value) -> &str {
    state["prewarm"]["state"].as_str().unwrap_or("")
}

fn code(state: &Value) -> String {
    state["room"]["code"].as_str().unwrap_or("").to_string()
}

fn invite(state: &Value) -> String {
    state["room"]["invite"].as_str().unwrap_or("").to_string()
}

/// E1: the prewarm goes preparing -> ready by itself; the test sends no UI command.
#[tokio::test]
async fn e1_prewarm_becomes_ready_without_any_ui_action() {
    let Some(python) = python("E1") else { return };
    let dir = TempDir::new("e1");
    let script = dir.script("stand_in.py", STAND_IN_LOG);
    let log = dir.path("pids.log");
    let (server, mut ui) = start_ui(stand_in_options(&python, &script, &log, &["1.5"])).await;

    let seen = watch_until(&mut ui, LONG, "prewarm ready", |s| prewarm_state(s) == "ready").await;
    assert!(
        seen.iter().chain(std::iter::once(&ui.state)).any(|s| prewarm_state(s) == "preparing"),
        "the preparation is reported while it runs"
    );
    let pids = wait_for_pids(&log, 1).await;
    assert_eq!(pids.len(), 1, "one tunnel child: {pids:?}");
    assert!(process_alive(pids[0]), "the tunnel child runs while prewarm is ready");
    assert!(ui.state["room"].is_null(), "no room was created");

    drop(ui);
    server.shutdown().await;
    wait_until_gone(pids[0], "E1 tunnel after shutdown").await;
}

/// E2: with prewarm ready, create_room shows the invite without waiting for a preparation, and
/// there is still exactly one tunnel child.
#[tokio::test]
async fn e2_create_room_when_ready_gives_the_invite_at_once_with_one_child() {
    let Some(python) = python("E2") else { return };
    let dir = TempDir::new("e2");
    let script = dir.script("stand_in.py", STAND_IN_LOG);
    let log = dir.path("pids.log");
    let (server, mut ui) = start_ui(stand_in_options(&python, &script, &log, &[])).await;
    watch_until(&mut ui, LONG, "prewarm ready", |s| prewarm_state(s) == "ready").await;

    let started = Instant::now();
    ui.send(json!({"type": "create_room"})).await;
    let seen = watch_until(&mut ui, LONG, "invite", |s| s["room"]["invite"].is_string()).await;
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(2), "invite after {elapsed:?}: must not wait");
    // Connecting to the ready endpoint may show its one-step progress ("connect") briefly; a
    // preparation (relay "preparing") must not be shown.
    let relays: Vec<&str> = seen
        .iter()
        .chain(std::iter::once(&ui.state))
        .map(|s| s["relay"].as_str().unwrap_or(""))
        .collect();
    assert!(!relays.contains(&"preparing"), "no preparing stage was shown: {relays:?}");
    assert_eq!(ui.state["room"]["invite_scope"], "tunnel", "invite_scope");
    assert!(invite(&ui.state).starts_with(&format!("wss://{TUNNEL_HOST}/room#")));
    assert_eq!(read_pids(&log).len(), 1, "exactly one tunnel child: {:?}", read_pids(&log));

    drop(ui);
    server.shutdown().await;
}

/// E3: create_room while the preparation runs completes after it, with no second child.
#[tokio::test]
async fn e3_create_room_during_preparing_completes_without_a_second_child() {
    let Some(python) = python("E3") else { return };
    let dir = TempDir::new("e3");
    let script = dir.script("stand_in.py", STAND_IN_LOG);
    let log = dir.path("pids.log");
    let (server, mut ui) = start_ui(stand_in_options(&python, &script, &log, &["2.5"])).await;
    watch_until(&mut ui, LONG, "prewarm preparing", |s| prewarm_state(s) == "preparing").await;
    wait_for_pids(&log, 1).await;

    ui.send(json!({"type": "create_room"})).await;
    ui.wait_for_within(LONG, "waiting for the preparation", |s| s["relay"] == "preparing").await;
    watch_until(&mut ui, LONG, "invite after preparation", |s| s["room"]["invite"].is_string())
        .await;
    assert_eq!(ui.state["room"]["invite_scope"], "tunnel");
    assert_eq!(read_pids(&log).len(), 1, "no second tunnel child: {:?}", read_pids(&log));

    drop(ui);
    server.shutdown().await;
}

/// E4: leave_room keeps the child; the next create_room is instant with a new code on the same
/// tunnel host, and still one child.
#[tokio::test]
async fn e4_leaving_keeps_the_tunnel_and_the_next_room_is_instant_with_a_new_code() {
    let Some(python) = python("E4") else { return };
    let dir = TempDir::new("e4");
    let script = dir.script("stand_in.py", STAND_IN_LOG);
    let log = dir.path("pids.log");
    let (server, mut ui) = start_ui(stand_in_options(&python, &script, &log, &[])).await;
    watch_until(&mut ui, LONG, "prewarm ready", |s| prewarm_state(s) == "ready").await;

    ui.send(json!({"type": "create_room"})).await;
    let first = ui.wait_for_within(LONG, "first invite", |s| s["room"]["invite"].is_string()).await;
    let first_code = code(&first);
    let pids = read_pids(&log);
    assert_eq!(pids.len(), 1);

    ui.send(json!({"type": "leave_room"})).await;
    ui.wait_for_within(LONG, "left the room", |s| s["room"].is_null() && s["relay"] == "idle")
        .await;
    assert_eq!(prewarm_state(&ui.state), "ready", "still ready after leaving");
    assert!(process_alive(pids[0]), "the tunnel child survives leave_room");

    let started = Instant::now();
    ui.send(json!({"type": "create_room"})).await;
    let second = ui
        .wait_for_within(Duration::from_secs(3), "second invite", |s| {
            s["room"]["invite"].is_string()
        })
        .await;
    assert!(started.elapsed() < Duration::from_secs(2), "second room is instant");
    assert_ne!(code(&second), first_code, "a new room gets a new code");
    assert!(invite(&second).starts_with(&format!("wss://{TUNNEL_HOST}/room#")), "same tunnel host");
    assert_eq!(read_pids(&log), pids, "no new child was started");

    drop(ui);
    server.shutdown().await;
    wait_until_gone(pids[0], "E4 tunnel after shutdown").await;
}

/// E5: prewarm false stops the child while outside a room; true prepares again.
#[tokio::test]
async fn e5_turning_prewarm_off_stops_the_child_and_on_prepares_again() {
    let Some(python) = python("E5") else { return };
    let dir = TempDir::new("e5");
    let script = dir.script("stand_in.py", STAND_IN_LOG);
    let log = dir.path("pids.log");
    let (server, mut ui) = start_ui(stand_in_options(&python, &script, &log, &[])).await;
    watch_until(&mut ui, LONG, "prewarm ready", |s| prewarm_state(s) == "ready").await;
    let first = wait_for_pids(&log, 1).await[0];

    ui.send(json!({"type": "set_config", "prewarm": false})).await;
    ui.wait_for_within(LONG, "prewarm off", |s| prewarm_state(s) == "off").await;
    wait_until_gone(first, "tunnel after prewarm false").await;
    assert_eq!(ui.state["config"]["prewarm"], false);

    ui.send(json!({"type": "set_config", "prewarm": true})).await;
    ui.wait_for_within(LONG, "prewarm ready again", |s| prewarm_state(s) == "ready").await;
    let pids = wait_for_pids(&log, 2).await;
    assert_eq!(pids.len(), 2, "a new child after prewarm true: {pids:?}");
    assert!(process_alive(pids[1]), "the new child runs");
    assert!(!process_alive(first), "the first child stays stopped");

    drop(ui);
    server.shutdown().await;
    wait_until_gone(pids[1], "E5 tunnel after shutdown").await;
}

/// E6: a child that exits on its own makes prewarm failed; the next create_room builds it again.
#[tokio::test]
async fn e6_child_exit_gives_failed_and_the_next_create_rebuilds_it() {
    let Some(python) = python("E6") else { return };
    let dir = TempDir::new("e6");
    let script = dir.script("stand_in.py", STAND_IN_LOG);
    let log = dir.path("pids.log");
    let (server, mut ui) =
        start_ui(stand_in_options(&python, &script, &log, &["0", "exit-first"])).await;

    ui.wait_for_within(LONG, "prewarm failed", |s| prewarm_state(s) == "failed").await;
    let pids = read_pids(&log);
    assert_eq!(pids.len(), 1, "the first child ran once");
    wait_until_gone(pids[0], "the exited tunnel child").await;

    ui.send(json!({"type": "create_room"})).await;
    ui.wait_for_within(LONG, "invite from a rebuilt tunnel", |s| {
        s["room"]["invite"].is_string() && s["relay"] == "connected"
    })
    .await;
    assert!(invite(&ui.state).starts_with(&format!("wss://{TUNNEL_HOST}/room#")));
    let pids = wait_for_pids(&log, 2).await;
    assert_eq!(pids.len(), 2, "the create started a second child: {pids:?}");
    assert!(process_alive(pids[1]), "the rebuilt child runs");

    drop(ui);
    server.shutdown().await;
    wait_until_gone(pids[1], "E6 rebuilt tunnel after shutdown").await;
}

/// E7: with relay_url set, or with tunnel "off", prewarm is off and no child is started.
#[tokio::test]
async fn e7_prewarm_is_off_with_a_relay_url_or_without_tunnel_and_spawns_nothing() {
    let Some(python) = python("E7") else { return };
    let dir = TempDir::new("e7");
    let script = dir.script("stand_in.py", STAND_IN_LOG);

    for (case, relay_url, tunnel) in
        [("relay_url", "ws://127.0.0.1:9/room", "auto"), ("tunnel_off", "", "off")]
    {
        let log = dir.path(&format!("{case}.log"));
        let mut options = stand_in_options(&python, &script, &log, &[]);
        options.config.relay_url = relay_url.to_string();
        options.config.tunnel = tunnel.to_string();
        let (server, mut ui) = start_ui(options).await;
        ui.wait_for_within(LONG, "prewarm off", |s| prewarm_state(s) == "off").await;
        // Give a wrongly started child time to show up.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(prewarm_state(&ui.state), "off", "{case}");
        assert!(read_pids(&log).is_empty(), "{case}: nothing is spawned");
        assert!(!log.exists(), "{case}: the stand-in never ran");
        drop(ui);
        server.shutdown().await;
    }
}

/// E8: shutting the app down terminates the prepared child.
#[tokio::test]
async fn e8_shutdown_terminates_the_child() {
    let Some(python) = python("E8") else { return };
    let dir = TempDir::new("e8");
    let script = dir.script("stand_in.py", STAND_IN_LOG);
    let log = dir.path("pids.log");
    let (server, mut ui) = start_ui(stand_in_options(&python, &script, &log, &[])).await;
    ui.wait_for_within(LONG, "prewarm ready", |s| prewarm_state(s) == "ready").await;
    let pids = wait_for_pids(&log, 1).await;
    assert!(process_alive(pids[0]), "child runs before shutdown");

    drop(ui);
    server.shutdown().await;
    wait_until_gone(pids[0], "E8 child after app shutdown").await;
}
