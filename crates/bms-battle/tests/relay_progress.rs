//! 12.7 (docs/battle.md): the preparation progress `UiState.relay_progress`.
//! With the Python stand-in tunnel (tests/common/tunnel.rs) and `tunnel_probe = false`, only the
//! `relay` and `tunnel` stages are reported (`settle` and `probe` are reported only when the
//! probe runs, so they are not observable here). The invite-join retry (`attempt`) is observed
//! against a dead loopback-free address (`localhost`, so that the retry applies).

mod common;

use bms_battle::server::{self, AppOptions};
use bms_battle::session::SessionParams;
use common::tunnel::*;
use common::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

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
        seen.extend(ui.observe(Duration::from_millis(30)).await);
    }
}

const TUNNEL_STEPS: [&str; 4] = ["relay", "tunnel", "settle", "probe"];

/// The on-demand preparation with a tunnel: its progress is shown while `relay` is `preparing`,
/// the stages follow the spec vocabulary, `elapsed_ms` grows, and the progress is gone once the
/// room exists.
#[tokio::test]
async fn r1_on_demand_preparation_reports_relay_progress_until_the_room_exists() {
    let Some(python) = python("R1") else { return };
    let dir = TempDir::new("r1");
    let script = dir.script("stand_in.py", STAND_IN_LOG);
    let log = dir.path("pids.log");
    // The URL appears 3 s after the start, so the tunnel stage lasts long enough to observe.
    let mut options = stand_in_options(&python, &script, &log, &["3"]);
    options.config.prewarm = false;
    options.prewarm = false;
    let server = server::start_app(options).await.expect("start app");
    let mut ui = Ui::connect(server.addr().port()).await;

    ui.send(json!({"type": "create_room"})).await;
    let seen = watch_until(&mut ui, LONG, "invite", |s| s["room"]["invite"].is_string()).await;
    let all: Vec<Value> = seen.iter().cloned().chain(std::iter::once(ui.state.clone())).collect();

    let preparing: Vec<&Value> = all.iter().filter(|s| s["relay"] == "preparing").collect();
    assert!(!preparing.is_empty(), "relay preparing was shown");
    let mut currents: Vec<&str> = Vec::new();
    let mut elapsed: Vec<u64> = Vec::new();
    for state in &preparing {
        let progress = &state["relay_progress"];
        assert!(progress.is_object(), "relay_progress is set while preparing: {state}");
        let steps: Vec<&str> = progress["steps"]
            .as_array()
            .expect("steps")
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(steps, TUNNEL_STEPS, "tunnel steps");
        let current = progress["current"].as_str().expect("current");
        assert!(TUNNEL_STEPS.contains(&current), "current {current} is a spec stage");
        currents.push(current);
        elapsed.push(progress["elapsed_ms"].as_u64().expect("elapsed_ms"));
    }
    assert!(currents.contains(&"tunnel"), "the tunnel stage is shown: {currents:?}");
    assert!(
        preparing.iter().any(|s| s["relay_progress"]["current"] == "tunnel"
            && s["relay_progress"]["remaining_ms"].is_u64()),
        "remaining_ms is estimated during the tunnel stage"
    );
    assert!(elapsed.windows(2).all(|w| w[0] <= w[1]), "elapsed_ms never decreases: {elapsed:?}");
    assert!(
        elapsed.last().unwrap_or(&0) > elapsed.first().unwrap_or(&0),
        "elapsed_ms increases across state messages: {elapsed:?}"
    );

    // Once the room exists the progress is gone.
    assert_eq!(ui.state["relay"], "connected");
    assert!(ui.state["relay_progress"].is_null(), "no progress with a room: {}", ui.state);

    drop(ui);
    server.shutdown().await;
}

/// An invite join against a dead address: the progress is `["connect"]`, and the `attempt`
/// appears from the second try on.
#[tokio::test]
async fn r2_invite_join_to_a_dead_address_shows_connect_and_attempts_from_the_second_try() {
    let dead_port = free_port();
    let mut options = AppOptions::new(0);
    options.session = SessionParams { go_delay_ms: 200, ..SessionParams::default() };
    options.config.tunnel = "off".to_string();
    options.config.prewarm = false;
    options.prewarm = false;
    options.invite_retry_attempts = 3;
    options.invite_retry_interval = Duration::from_millis(500);
    let server = server::start_app(options).await.expect("start app");
    let mut ui = Ui::connect(server.addr().port()).await;

    // `localhost` (not 127.0.0.1) so that the retry applies to this address.
    let invite = format!("ws://localhost:{dead_port}/room#ABCDEF");
    ui.send(json!({"type": "join_room", "code": invite})).await;
    let seen =
        watch_until(&mut ui, LONG, "unreachable", |s| s["relay_error"] == "unreachable").await;
    let all: Vec<Value> = seen.iter().cloned().chain(std::iter::once(ui.state.clone())).collect();

    let connecting: Vec<&Value> = all.iter().filter(|s| s["relay"] == "connecting").collect();
    assert!(!connecting.is_empty(), "relay connecting was shown");
    for state in &connecting {
        let progress = &state["relay_progress"];
        assert!(progress.is_object(), "progress while connecting: {state}");
        assert_eq!(progress["steps"], json!(["connect"]), "steps of an invite join");
        assert_eq!(progress["current"], "connect");
    }
    let first_attempt = connecting[0]["relay_progress"]["attempt"].clone();
    assert!(first_attempt.is_null(), "the first try has no attempt: {first_attempt}");
    assert!(
        connecting.iter().any(|s| s["relay_progress"]["attempt"] == json!({"n": 2, "max": 3})),
        "attempt 2 of 3 is shown from the second try"
    );
    assert!(
        connecting.iter().all(|s| s["relay_progress"]["attempt"].is_null()
            || s["relay_progress"]["attempt"]["n"].as_u64().is_some_and(|n| n >= 2)),
        "no attempt number below 2"
    );
    assert_eq!(ui.state["relay"], "error");
    assert!(ui.state["relay_progress"].is_null(), "no progress after the failure");

    drop(ui);
    server.shutdown().await;
}
