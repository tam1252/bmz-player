//! F8 (docs/battle.md 14.4): one round between two `sim` players through a relay and two
//! bms-battle apps, with different load times (1 s and 4 s). With both sims holding the start,
//! `round.start_offset_ms` stays within +-300 ms during play. With one sim not holding (legacy
//! start), the offset is about the 3 s load-time difference.
//! Both scenarios run in parallel; each has its own relay, apps and sims. Every wait has a timeout.

mod common;

use bms_battle::sim::{self, SimOptions, SimStats};
use common::*;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Upper bound for each wait (sim loads, countdown, lead, song).
const LONG: Duration = Duration::from_secs(30);
/// Countdown of the apps (short, to keep the test quick).
const GO_DELAY_MS: u32 = 1000;
/// Length of the synthetic song. Longer than the 3 s load-time difference, so that both sims are
/// playing at the same time (the offset is taken against the latest own tick).
const SONG: Duration = Duration::from_secs(6);

fn sim_options(port: u16, name: &str, start_delay: Duration, start_hold: bool) -> SimOptions {
    let mut opts = SimOptions::new(port);
    opts.name = name.to_string();
    opts.song_duration = SONG;
    opts.start_delay = start_delay;
    opts.start_hold = start_hold;
    opts.chart_index = 0;
    opts
}

/// Host picks round 1 (as in sim_match.rs): propose once the candidate is known.
async fn propose_and_confirm(host: &mut Ui, guest: &mut Ui) {
    host.wait_for_within(LONG, "candidate (host)", |s| {
        s["room"]["candidate"]["sha256"].is_string() && phase(s) == "idle"
    })
    .await;
    host.send(json!({"type": "propose"})).await;
    host.wait_for_within(LONG, "confirm (host)", |s| phase(s) == "confirm").await;
    guest.wait_for_within(LONG, "confirm (guest)", |s| phase(s) == "confirm").await;
    host.send(json!({"type": "ready", "ready": true})).await;
    guest.send(json!({"type": "ready", "ready": true})).await;
}

/// Watches `ui` until its round reaches `finished`. Returns the `start_offset_ms` values seen
/// while both plays were running (non-null ones only). After one side's play has ended, the
/// offset compares the other side with that side's last tick, so it is not a measure any more.
async fn offsets_while_playing(ui: &mut Ui) -> Vec<i64> {
    let deadline = Instant::now() + LONG;
    let mut offsets = Vec::new();
    loop {
        for state in ui.observe(Duration::from_millis(100)).await {
            let round = &state["room"]["round"];
            let both_playing = round["me"]["playing"] == true && round["peer"]["playing"] == true;
            if phase(&state) == "playing"
                && both_playing
                && let Some(offset) = round["start_offset_ms"].as_i64()
            {
                offsets.push(offset);
            }
        }
        if phase(&ui.state) == "finished" {
            break;
        }
        assert!(Instant::now() < deadline, "round did not finish; last state: {}", ui.state);
    }
    offsets
}

struct Pair {
    relay: bms_battle::ServerHandle,
    host: Server,
    guest: Server,
}

async fn start_pair() -> Pair {
    let relay = start_relay().await;
    let host = start_server(GO_DELAY_MS).await;
    let guest = start_server(GO_DELAY_MS).await;
    Pair { relay, host, guest }
}

async fn stop_pair(pair: Pair, sims: Vec<tokio::task::JoinHandle<anyhow::Result<()>>>) {
    for sim in sims {
        sim.abort();
    }
    drop(pair.host.ui);
    drop(pair.guest.ui);
    pair.host.handle.shutdown().await;
    pair.guest.handle.shutdown().await;
    pair.relay.shutdown().await;
}

#[tokio::test]
async fn f8_both_sims_holding_keep_the_start_offset_within_300_ms() {
    let mut pair = start_pair().await;
    let relay_url = format!("ws://{}/room", pair.relay.addr());
    // Host sim loads in 1 s, guest sim in 4 s; both hold the start.
    let host_sim = tokio::spawn(sim::run_with_stats(
        sim_options(pair.host.handle.addr().port(), "sim-host", Duration::from_secs(1), true),
        Arc::new(SimStats::default()),
    ));
    let guest_sim = tokio::spawn(sim::run_with_stats(
        sim_options(pair.guest.handle.addr().port(), "sim-guest", Duration::from_secs(4), true),
        Arc::new(SimStats::default()),
    ));

    form_room(&mut pair.host.ui, &mut pair.guest.ui, &relay_url).await;
    propose_and_confirm(&mut pair.host.ui, &mut pair.guest.ui).await;

    // Both pass through the held start; the offset is observed on both sides while playing.
    let (host_offsets, guest_offsets) = tokio::join!(
        offsets_while_playing(&mut pair.host.ui),
        offsets_while_playing(&mut pair.guest.ui)
    );

    assert!(host_offsets.len() >= 3, "offsets seen on the host while playing: {host_offsets:?}");
    assert!(guest_offsets.len() >= 3, "offsets seen on the guest while playing: {guest_offsets:?}");
    for (side, offsets) in [("host", &host_offsets), ("guest", &guest_offsets)] {
        for offset in offsets {
            assert!(
                offset.abs() <= 300,
                "{side}: round.start_offset_ms {offset} must stay within +-300 ms (held start)"
            );
        }
    }
    stop_pair(pair, vec![host_sim, guest_sim]).await;
}

#[tokio::test]
async fn f8_one_sim_without_hold_leaves_the_start_offset_at_about_3_seconds() {
    let mut pair = start_pair().await;
    let relay_url = format!("ws://{}/room", pair.relay.addr());
    // Host sim holds (but the guest does not advertise start_hold, so both use the legacy start).
    let host_sim = tokio::spawn(sim::run_with_stats(
        sim_options(pair.host.handle.addr().port(), "sim-host", Duration::from_secs(1), true),
        Arc::new(SimStats::default()),
    ));
    let guest_sim = tokio::spawn(sim::run_with_stats(
        sim_options(pair.guest.handle.addr().port(), "sim-guest", Duration::from_secs(4), false),
        Arc::new(SimStats::default()),
    ));

    form_room(&mut pair.host.ui, &mut pair.guest.ui, &relay_url).await;
    propose_and_confirm(&mut pair.host.ui, &mut pair.guest.ui).await;

    let host_offsets = offsets_while_playing(&mut pair.host.ui).await;
    assert!(!host_offsets.is_empty(), "offsets seen on the host while playing");
    // The host's sim started about 3 s before the guest's, so its chart time leads.
    assert!(host_offsets.len() >= 3, "offsets seen while both plays run: {host_offsets:?}");
    for offset in &host_offsets {
        assert!(
            *offset > 2000,
            "round.start_offset_ms {offset} should be about 3000 (legacy start)"
        );
    }
    stop_pair(pair, vec![host_sim, guest_sim]).await;
}
