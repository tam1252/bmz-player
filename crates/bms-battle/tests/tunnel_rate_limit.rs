//! Rate limiting of the quick tunnel (docs/battle.md 12.4, 12.9): a 429 from the tunnel service is
//! reported as `tunnel_rate_limited`, is not retried automatically, and leaves a suggested wait in
//! `UiState.tunnel_retry_after_ms`.
//!
//! - `is_rate_limit_line` on realistic cloudflared lines.
//! - The on-demand path and the prewarm path through the app, with a Python stand-in tunnel
//!   (tests/common/tunnel.rs). The real cloudflared is never started. Child processes are checked
//!   by PID only. Without a Python interpreter the server tests print SKIP and return.
//! - The wait rules on the pure `Session` with an injected clock (no sleeping).

mod common;

use bms_battle::ServerHandle;
use bms_battle::config::Config;
use bms_battle::embedded::is_rate_limit_line;
use bms_battle::server::{self, AppOptions};
use bms_battle::session::{
    Input, Output, SeedFn, Session, SessionOptions, SessionParams, UiCommand,
};
use common::tunnel::*;
use common::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// The suggested wait after a rate-limited failure, in milliseconds (docs/battle.md 12.4).
const RETRY_WAIT_MS: u64 = 600_000;

/// Stand-in that prints the rate-limit line of cloudflared (error 1015 / status 429) and exits.
/// argv: script, PID log.
const STAND_IN_429: &str = r#"
import os, sys
with open(sys.argv[1], "a") as f:
    f.write(str(os.getpid()) + "\n")
sys.stderr.write("ERR Error unmarshaling QuickTunnel response: error code: 1015 error=\"invalid character 'e' looking for beginning of value\" status_code=\"429 Too Many Requests\"\n")
sys.stderr.flush()
sys.exit(1)
"#;

/// Stand-in whose 429 line arrives split over two reads (the first ends in "status_code=\"4").
const STAND_IN_429_SPLIT: &str = r#"
import os, sys, time
with open(sys.argv[1], "a") as f:
    f.write(str(os.getpid()) + "\n")
sys.stderr.write("ERR Error unmarshaling QuickTunnel response: status_code=\"4")
sys.stderr.flush()
time.sleep(0.3)
sys.stderr.write("29 Too Many Requests\"\n")
sys.stderr.flush()
time.sleep(0.2)
sys.exit(1)
"#;

/// Stand-in that fails for another reason (no 429 anywhere) and exits at once. argv: script, PID log.
const STAND_IN_OTHER_FAIL: &str = r#"
import os, sys
with open(sys.argv[1], "a") as f:
    f.write(str(os.getpid()) + "\n")
sys.stderr.write("ERR failed to request quick Tunnel: connection reset by peer\n")
sys.stderr.flush()
sys.exit(3)
"#;

// ---------------------------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------------------------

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

fn retry_ms(state: &Value) -> Option<u64> {
    state["tunnel_retry_after_ms"].as_u64()
}

/// No state of the list shows an invite: a failed tunnel must not fall back to a LAN room.
fn assert_no_invite(states: &[Value], what: &str) {
    for state in states {
        assert!(
            !state["room"]["invite"].is_string(),
            "{what}: an invite appeared (LAN fallback?): {state}"
        );
    }
}

/// Options for the on-demand path: prewarm off, so only "部屋を作る" starts the tunnel.
fn on_demand_options(
    python: &std::path::Path,
    script: &std::path::Path,
    log: &std::path::Path,
) -> AppOptions {
    let mut options = stand_in_options(python, script, log, &[]);
    options.prewarm = false;
    options.config.prewarm = false;
    options
}

// ---------------------------------------------------------------------------------------------
// 1. the line check
// ---------------------------------------------------------------------------------------------

#[test]
fn rate_limit_lines_of_cloudflared_are_recognised() {
    for line in [
        r#"ERR Error unmarshaling QuickTunnel response: error code: 1015 error="invalid character 'e' looking for beginning of value" status_code="429 Too Many Requests""#,
        "ERR failed to request quick Tunnel: unexpected response, status 429",
        "quick tunnel provisioning failed with status 429",
        "quick tunnel provisioning failed with status 429: [10000] Tunnelstore request failed",
    ] {
        assert!(is_rate_limit_line(line), "should be a rate-limit line: {line}");
    }
}

#[test]
fn ordinary_lines_are_not_rate_limit_lines() {
    for line in [
        "INF |  Your quick Tunnel has been created! Visit it at https://abc-def.trycloudflare.com",
        "INF Registered tunnel connection connIndex=0 ip=198.41.200.4290 location=ams",
        "INF Requesting new quick Tunnel on trycloudflare.com...",
        "INF request finished in 4290 ms",
        "quick tunnel provisioning failed with status 500",
        "",
    ] {
        assert!(!is_rate_limit_line(line), "should not be a rate-limit line: {line}");
    }
}

/// Not a 429: a longer status number that only starts with "429" (docs/battle.md 12.4 says
/// `status 429`). Expected to fail while the check is a plain substring match.
#[test]
fn status_4290_is_not_a_429() {
    assert!(
        !is_rate_limit_line("quick tunnel provisioning failed with status 4290"),
        "status 4290 is not HTTP 429"
    );
}

// ---------------------------------------------------------------------------------------------
// 2. on-demand create (prewarm off)
// ---------------------------------------------------------------------------------------------

/// A 429 on "部屋を作る" is reported as `tunnel_rate_limited` with no room and no LAN fallback;
/// the stand-in runs once and nothing retries it; the suggested wait is about 10 minutes.
#[tokio::test]
async fn on_demand_429_is_reported_once_with_a_wait_and_no_lan_fallback() {
    let Some(python) = python("R2") else { return };
    let dir = TempDir::new("r2");
    let script = dir.script("stand_in_429.py", STAND_IN_429);
    let log = dir.path("pids.log");
    let (server, mut ui) = start_ui(on_demand_options(&python, &script, &log)).await;

    ui.send(json!({"type": "create_room"})).await;
    let mut seen =
        watch_until(&mut ui, LONG, "rate-limited failure", |s| s["relay"] == "error").await;
    seen.push(ui.state.clone());
    assert_eq!(ui.state["relay_error"], "tunnel_rate_limited", "state: {}", ui.state);
    assert!(ui.state["room"].is_null(), "no room after a refusal: {}", ui.state);
    let retry = retry_ms(&ui.state).expect("tunnel_retry_after_ms after a refusal");
    assert!(
        retry > RETRY_WAIT_MS - 10_000 && retry <= RETRY_WAIT_MS,
        "tunnel_retry_after_ms right after the refusal: {retry}"
    );

    seen.extend(ui.observe(Duration::from_secs(4)).await);
    assert_eq!(read_pids(&log).len(), 1, "no automatic retry: {:?}", read_pids(&log));
    assert_eq!(ui.state["relay"], "error", "still failed: {}", ui.state);
    assert_no_invite(&seen, "on-demand 429");

    drop(ui);
    server.shutdown().await;
    for pid in read_pids(&log) {
        wait_until_gone(pid, "R2 stand-in after shutdown").await;
    }
}

/// "部屋を作る" still tries again while the wait is running: the stand-in starts once more, and the
/// wait is restarted from that refusal.
#[tokio::test]
async fn create_room_during_the_wait_tries_the_tunnel_again() {
    let Some(python) = python("R2b") else { return };
    let dir = TempDir::new("r2b");
    let script = dir.script("stand_in_429.py", STAND_IN_429);
    let log = dir.path("pids.log");
    let (server, mut ui) = start_ui(on_demand_options(&python, &script, &log)).await;

    ui.send(json!({"type": "create_room"})).await;
    ui.wait_for_within(LONG, "first refusal", |s| s["relay"] == "error").await;
    assert_eq!(read_pids(&log).len(), 1, "one start so far: {:?}", read_pids(&log));
    assert!(retry_ms(&ui.state).is_some_and(|ms| ms > 0), "the wait is running");

    ui.send(json!({"type": "create_room"})).await;
    let pids = wait_for_pids(&log, 2).await;
    assert_eq!(pids.len(), 2, "exactly one more start: {pids:?}");
    let seen = ui.observe(Duration::from_secs(1)).await;
    assert_eq!(ui.state["relay_error"], "tunnel_rate_limited", "refused again: {}", ui.state);
    assert!(ui.state["room"].is_null());
    let retry = retry_ms(&ui.state).expect("the wait is running again");
    assert!(retry > RETRY_WAIT_MS - 10_000 && retry <= RETRY_WAIT_MS, "retry: {retry}");
    assert_no_invite(&seen, "second create");

    drop(ui);
    server.shutdown().await;
    for pid in read_pids(&log) {
        wait_until_gone(pid, "R2b stand-in after shutdown").await;
    }
}

/// Robustness: the 429 line split over two reads is still recognised (the scan works on each read).
/// Not in the spec's words, so a failure here is reported as a gap rather than a spec mismatch.
#[tokio::test]
async fn on_demand_429_line_split_over_two_reads_is_still_rate_limited() {
    let Some(python) = python("R2s") else { return };
    let dir = TempDir::new("r2s");
    let script = dir.script("stand_in_429_split.py", STAND_IN_429_SPLIT);
    let log = dir.path("pids.log");
    let (server, mut ui) = start_ui(on_demand_options(&python, &script, &log)).await;

    ui.send(json!({"type": "create_room"})).await;
    ui.wait_for_within(LONG, "refusal", |s| s["relay"] == "error").await;
    assert_eq!(ui.state["relay_error"], "tunnel_rate_limited", "state: {}", ui.state);

    drop(ui);
    server.shutdown().await;
    for pid in read_pids(&log) {
        wait_until_gone(pid, "R2s stand-in after shutdown").await;
    }
}

// ---------------------------------------------------------------------------------------------
// 3. prewarm (startup)
// ---------------------------------------------------------------------------------------------

/// The startup preparation that is refused: `prewarm.reason` is `tunnel_rate_limited`, the stand-in
/// is not started again by itself, and the remaining wait counts down between two state reads.
#[tokio::test]
async fn prewarm_429_fails_with_reason_once_and_the_wait_counts_down() {
    let Some(python) = python("R3") else { return };
    let dir = TempDir::new("r3");
    let script = dir.script("stand_in_429.py", STAND_IN_429);
    let log = dir.path("pids.log");
    let (server, mut ui) = start_ui(stand_in_options(&python, &script, &log, &[])).await;

    let mut seen =
        watch_until(&mut ui, LONG, "prewarm failed", |s| prewarm_state(s) == "failed").await;
    seen.push(ui.state.clone());
    assert_eq!(ui.state["prewarm"]["reason"], "tunnel_rate_limited", "state: {}", ui.state);
    assert!(ui.state["room"].is_null(), "no room was created: {}", ui.state);
    assert_eq!(read_pids(&log).len(), 1, "one start: {:?}", read_pids(&log));

    seen.extend(ui.observe(Duration::from_secs(3)).await);
    assert_eq!(read_pids(&log).len(), 1, "not started again by itself: {:?}", read_pids(&log));
    assert_eq!(prewarm_state(&ui.state), "failed", "stays failed: {}", ui.state);
    let first = retry_ms(&ui.state).expect("the wait is reported after a refusal");
    assert!(first > 0 && first <= RETRY_WAIT_MS, "first read: {first}");

    seen.extend(ui.observe(Duration::from_millis(2500)).await);
    let second = retry_ms(&ui.state).expect("the wait is still running");
    assert!(second < first, "the wait counts down: {first} -> {second}");
    assert!(first - second >= 1000, "about the time between reads: {first} -> {second}");
    assert_no_invite(&seen, "prewarm 429");

    drop(ui);
    server.shutdown().await;
    for pid in read_pids(&log) {
        wait_until_gone(pid, "R3 stand-in after shutdown").await;
    }
}

// ---------------------------------------------------------------------------------------------
// 4. other failures keep tunnel_failed and no wait
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn on_demand_exit_without_429_is_tunnel_failed_with_no_wait() {
    let Some(python) = python("R4a") else { return };
    let dir = TempDir::new("r4a");
    let script = dir.script("stand_in_other.py", STAND_IN_OTHER_FAIL);
    let log = dir.path("pids.log");
    let (server, mut ui) = start_ui(on_demand_options(&python, &script, &log)).await;

    ui.send(json!({"type": "create_room"})).await;
    let mut seen = watch_until(&mut ui, LONG, "tunnel failure", |s| s["relay"] == "error").await;
    seen.push(ui.state.clone());
    assert_eq!(ui.state["relay_error"], "tunnel_failed", "state: {}", ui.state);
    assert!(retry_ms(&ui.state).is_none(), "no wait without a refusal: {}", ui.state);
    seen.extend(ui.observe(Duration::from_secs(2)).await);
    assert_eq!(read_pids(&log).len(), 1, "no retry: {:?}", read_pids(&log));
    assert_no_invite(&seen, "on-demand tunnel_failed");

    drop(ui);
    server.shutdown().await;
    for pid in read_pids(&log) {
        wait_until_gone(pid, "R4a stand-in after shutdown").await;
    }
}

#[tokio::test]
async fn prewarm_exit_without_429_is_failed_with_reason_tunnel_failed_and_no_wait() {
    let Some(python) = python("R4b") else { return };
    let dir = TempDir::new("r4b");
    let script = dir.script("stand_in_other.py", STAND_IN_OTHER_FAIL);
    let log = dir.path("pids.log");
    let (server, mut ui) = start_ui(stand_in_options(&python, &script, &log, &[])).await;

    let mut seen =
        watch_until(&mut ui, LONG, "prewarm failed", |s| prewarm_state(s) == "failed").await;
    seen.push(ui.state.clone());
    assert_eq!(ui.state["prewarm"]["reason"], "tunnel_failed", "state: {}", ui.state);
    assert!(retry_ms(&ui.state).is_none(), "no wait without a refusal: {}", ui.state);
    seen.extend(ui.observe(Duration::from_secs(2)).await);
    assert_eq!(read_pids(&log).len(), 1, "no restart: {:?}", read_pids(&log));
    assert_no_invite(&seen, "prewarm tunnel_failed");

    drop(ui);
    server.shutdown().await;
    for pid in read_pids(&log) {
        wait_until_gone(pid, "R4b stand-in after shutdown").await;
    }
}

// ---------------------------------------------------------------------------------------------
// 6. the wait rules on the pure Session (injected clock)
// ---------------------------------------------------------------------------------------------

fn embedded_starts(outputs: &[Output]) -> usize {
    outputs.iter().filter(|o| matches!(o, Output::EmbeddedStart(_))).count()
}

/// A session with prewarm on, tunnel "auto", no relay URL, and a tunnel program found. The
/// startup preparation begins on `TunnelAvailable`; that call must start exactly one endpoint.
fn prewarming_session(now: Instant) -> Session {
    let mut counter = 0_u64;
    let rng: SeedFn = Box::new(move || {
        counter += 1;
        counter
    });
    let params = SessionParams { go_delay_ms: 0, ..SessionParams::default() };
    let config = Config {
        name: "host".to_string(),
        relay_url: String::new(),
        tunnel: "auto".to_string(),
        prewarm: true,
        ..Config::default()
    };
    let mut session = Session::new(config, params, rng);
    session
        .handle(now, Input::Setup(SessionOptions { prewarm: true, ..SessionOptions::default() }));
    let outputs = session.handle(now, Input::TunnelAvailable(true));
    assert_eq!(embedded_starts(&outputs), 1, "startup preparation begins once");
    session
}

fn set_prewarm(value: bool) -> Input {
    Input::Ui(UiCommand::SetConfig {
        name: None,
        relay_url: None,
        note_speed: None,
        tunnel: None,
        public_url: None,
        prewarm: Some(value),
        side: None,
        public_relay: None,
        auto_flow: None,
        reports: None,
        capacity: None,
    })
}

/// The wait is about 6 minutes at t0 + 4 min, gone at t0 + 10 min (or 0; the spec says `null`
/// only when no refusal was made), and nothing is shown before a refusal.
#[test]
fn session_wait_is_about_six_minutes_at_four_minutes_and_gone_at_ten() {
    let t0 = Instant::now();
    let mut session = prewarming_session(t0);
    assert!(session.ui_state(t0).tunnel_retry_after_ms.is_none(), "no refusal, no wait");

    session.handle(t0, Input::EmbeddedFailed("tunnel_rate_limited".to_string()));
    let state = session.ui_state(t0);
    assert_eq!(state.prewarm.state, "failed");
    assert_eq!(state.prewarm.reason.as_deref(), Some("tunnel_rate_limited"));
    assert!(state.room.is_none());

    let at_4 = session.ui_state(t0 + Duration::from_secs(240)).tunnel_retry_after_ms;
    let at_4 = at_4.expect("the wait is running at 4 minutes");
    assert!((359_000..=360_000).contains(&at_4), "about 6 minutes left at 4 minutes: {at_4}");

    // The spec says `null` when there is no refusal; after the 10 minutes it does not say. The
    // implementation gives `null`; `0` would also be a reasonable reading (see the report).
    let at_10 = session.ui_state(t0 + Duration::from_secs(600)).tunnel_retry_after_ms;
    assert!(matches!(at_10, None | Some(0)), "the wait is over at 10 minutes: {at_10:?}");
}

/// "部屋を作る" is still accepted during the wait and starts the tunnel.
#[test]
fn session_create_room_during_the_wait_starts_the_tunnel() {
    let t0 = Instant::now();
    let mut session = prewarming_session(t0);
    session.handle(t0, Input::EmbeddedFailed("tunnel_rate_limited".to_string()));

    let t1 = t0 + Duration::from_secs(240);
    let outputs = session.handle(t1, Input::Ui(UiCommand::CreateRoom { capacity: None }));
    assert_eq!(embedded_starts(&outputs), 1, "create room starts the tunnel during the wait");
    assert_eq!(session.ui_state(t1).relay, "preparing");
}

/// Unrelated events after the wait do not restart the failed startup preparation (docs/battle.md
/// 12.4: the startup preparation is not retried automatically).
#[test]
fn session_failed_prewarm_is_not_restarted_by_unrelated_input_after_the_wait() {
    let t0 = Instant::now();
    let mut session = prewarming_session(t0);
    session.handle(t0, Input::EmbeddedFailed("tunnel_rate_limited".to_string()));

    let t1 = t0 + Duration::from_secs(600);
    let outputs = session.handle(t1, Input::LinkConnected);
    assert_eq!(embedded_starts(&outputs), 0, "no automatic restart after the wait");
    assert_eq!(session.ui_state(t1).prewarm.state, "failed");
}

/// After the wait, a config change re-evaluates the conditions (docs/battle.md 12.9) and prepares
/// again.
#[test]
fn session_config_change_after_the_wait_prepares_again() {
    let t0 = Instant::now();
    let mut session = prewarming_session(t0);
    session.handle(t0, Input::EmbeddedFailed("tunnel_rate_limited".to_string()));

    let t1 = t0 + Duration::from_secs(600);
    session.handle(t1, set_prewarm(false));
    let outputs = session.handle(t1, set_prewarm(true));
    assert_eq!(embedded_starts(&outputs), 1, "prewarm true again after the wait prepares");
    assert_eq!(session.ui_state(t1).prewarm.state, "preparing");
}

// ---------------------------------------------------------------------------------------------
// Open questions (not asserted, see the report): a config change during the wait. The spec
// names the re-evaluation conditions in 12.9 but not the 10-minute wait, so the test would be
// guessing which way it should go.
// ---------------------------------------------------------------------------------------------
