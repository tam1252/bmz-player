//! J8 (docs/battle.md 16.5, bms-battle): a room of two different kinds of player, both simulated.
//! One `sim` is `--engine lr2 --caps none` (it sends only the required messages and starts its
//! own plays), the other is the default BMZ `sim`. One round runs to the end and a winner is
//! shown on both sides. Uses the same relay / server helpers as `sim_match.rs`.

mod common;

use bms_battle::sim::{self, SimOptions, SimStats};
use common::*;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Long enough for a 1.5 s synthetic song plus the countdown on a busy machine.
const LONG: Duration = Duration::from_secs(30);

fn bmz_options(port: u16) -> SimOptions {
    let mut opts = SimOptions::new(port);
    opts.name = "sim-bmz".to_string();
    opts.song_duration = Duration::from_millis(1500);
    opts.start_delay = Duration::from_millis(100);
    opts
}

fn lr2_options(port: u16) -> SimOptions {
    let mut opts = SimOptions::new(port);
    opts.name = "sim-lr2".to_string();
    opts.engine = "lr2".to_string();
    // `--caps none`: only the required messages; the play is started by the sim itself.
    opts.caps = Some(Vec::new());
    opts.start_after = Duration::from_millis(300);
    opts.song_duration = Duration::from_millis(1500);
    opts
}

#[tokio::test]
async fn j8_one_round_between_an_lr2_sim_without_caps_and_a_bmz_sim_finishes_with_a_winner() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = start_server(200).await;
    let mut guest = start_server(200).await;

    let lr2_stats = Arc::new(SimStats::default());
    let bmz_stats = Arc::new(SimStats::default());
    let lr2_sim = tokio::spawn(sim::run_with_stats(
        lr2_options(host.handle.addr().port()),
        lr2_stats.clone(),
    ));
    let bmz_sim = tokio::spawn(sim::run_with_stats(
        bmz_options(guest.handle.addr().port()),
        bmz_stats.clone(),
    ));

    form_room(&mut host.ui, &mut guest.ui, &relay_url).await;

    // The host (the lr2 side) picks round 1.
    host.ui
        .wait_for_within(LONG, "candidate", |s| {
            s["room"]["candidate"]["sha256"].is_string() && phase(s) == "idle"
        })
        .await;
    host.ui.send(json!({"type": "propose"})).await;

    host.ui.wait_for_within(LONG, "confirm (host)", |s| phase(s) == "confirm").await;
    guest.ui.wait_for_within(LONG, "confirm (guest)", |s| phase(s) == "confirm").await;
    host.ui.send(json!({"type": "ready", "ready": true})).await;
    guest.ui.send(json!({"type": "ready", "ready": true})).await;

    let host_state =
        host.ui.wait_for_within(LONG, "finished (host)", |s| phase(s) == "finished").await;
    let guest_state =
        guest.ui.wait_for_within(LONG, "finished (guest)", |s| phase(s) == "finished").await;

    // A winner (or a draw) is decided on both sides, and the two sides agree.
    let host_winner = host_state["room"]["round"]["winner"].clone();
    let guest_winner = guest_state["room"]["round"]["winner"].clone();
    assert!(host_winner.is_string(), "host shows the round result: {host_state}");
    let mirrored = match host_winner.as_str() {
        Some("me") => "peer",
        Some("peer") => "me",
        _ => "draw",
    };
    assert_eq!(guest_winner, json!(mirrored), "the guest sees the mirror of the host's result");
    assert_eq!(
        host_state["room"]["wins"]["draws"].as_u64().unwrap_or(0)
            + host_state["room"]["wins"]["me"].as_u64().unwrap_or(0)
            + host_state["room"]["wins"]["peer"].as_u64().unwrap_or(0),
        1
    );

    // The room is of two engines, on both sides.
    assert_eq!(host_state["room"]["mixed_engine"], true);
    assert_eq!(guest_state["room"]["mixed_engine"], true);

    // Both sims played the round; the lr2 sim never received start_chart or arm (no caps; and a
    // mixed room sends no arm).
    assert!(lr2_stats.plays_finished.load(Ordering::Relaxed) >= 1, "lr2 sim finished a play");
    assert!(bmz_stats.plays_finished.load(Ordering::Relaxed) >= 1, "bmz sim finished a play");
    assert_eq!(lr2_stats.start_charts.load(Ordering::Relaxed), 0, "no start_chart to the lr2 sim");
    assert!(lr2_stats.last_arm.lock().expect("lock").is_none(), "no arm in a mixed room");
    assert!(bmz_stats.last_arm.lock().expect("lock").is_none(), "no arm in a mixed room");

    lr2_sim.abort();
    bmz_sim.abort();
    drop(host.ui);
    drop(guest.ui);
    host.handle.shutdown().await;
    guest.handle.shutdown().await;
    relay.shutdown().await;
}
