//! A10 (bms-battle): two `sim` players and a relay play a 3-round match through the two `/ui`
//! sockets. The match finishes, the wins add up to the rounds on each side, and the two sims
//! report the same layout hash in every round. docs/battle.md 6.5, 8.1.

mod common;

use bms_battle::sim::{self, SimOptions, SimStats};
use common::*;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const ROUNDS: u64 = 3;
/// Long enough for a 1.5 s synthetic song plus the countdown on a busy machine.
const LONG: Duration = Duration::from_secs(30);

fn sim_options(port: u16, name: &str) -> SimOptions {
    let mut opts = SimOptions::new(port);
    opts.name = name.to_string();
    opts.song_duration = Duration::from_millis(1500);
    opts.start_delay = Duration::from_millis(100);
    opts.chart_index = 0;
    opts
}

/// The picker proposes once its sim has reported the candidate.
async fn propose(ui: &mut Ui) {
    ui.wait_for_within(LONG, "candidate", |s| {
        s["room"]["candidate"]["sha256"].is_string() && phase(s) == "idle"
    })
    .await;
    ui.send(json!({"type": "propose"})).await;
}

#[tokio::test]
async fn three_round_match_between_two_sims_finishes_consistently() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = start_server(200).await;
    let mut guest = start_server(200).await;

    let host_stats = Arc::new(SimStats::default());
    let guest_stats = Arc::new(SimStats::default());
    let host_sim = tokio::spawn(sim::run_with_stats(
        sim_options(host.handle.addr().port(), "sim-host"),
        host_stats.clone(),
    ));
    let guest_sim = tokio::spawn(sim::run_with_stats(
        sim_options(guest.handle.addr().port(), "sim-guest"),
        guest_stats.clone(),
    ));

    form_room(&mut host.ui, &mut guest.ui, &relay_url).await;

    for round in 1..=ROUNDS {
        // Alternate: round 1 host, round 2 guest, round 3 host.
        if round % 2 == 1 {
            propose(&mut host.ui).await;
        } else {
            propose(&mut guest.ui).await;
        }
        host.ui.wait_for_within(LONG, "confirm (host)", |s| phase(s) == "confirm").await;
        guest.ui.wait_for_within(LONG, "confirm (guest)", |s| phase(s) == "confirm").await;

        host.ui.send(json!({"type": "ready", "ready": true})).await;
        guest.ui.send(json!({"type": "ready", "ready": true})).await;

        let host_state =
            host.ui.wait_for_within(LONG, "finished (host)", |s| phase(s) == "finished").await;
        let guest_state =
            guest.ui.wait_for_within(LONG, "finished (guest)", |s| phase(s) == "finished").await;

        check_wins(&host_state, &guest_state, round);

        if round < ROUNDS {
            host.ui.send(json!({"type": "next_round"})).await;
            guest.ui.send(json!({"type": "next_round"})).await;
            let next = round + 1;
            host.ui
                .wait_for("idle (host)", |s| {
                    phase(s) == "idle" && s["room"]["round"]["number"] == next
                })
                .await;
            guest
                .ui
                .wait_for("idle (guest)", |s| {
                    phase(s) == "idle" && s["room"]["round"]["number"] == next
                })
                .await;
        } else {
            // The match is over on both sides.
            assert!(
                host.ui.state["room"]["match_winner"].is_string(),
                "host shows a match winner: {}",
                host.ui.state
            );
            assert!(
                guest.ui.state["room"]["match_winner"].is_string(),
                "guest shows a match winner: {}",
                guest.ui.state
            );
            assert_eq!(
                match_winner_mirror(&host.ui.state["room"]["match_winner"]),
                guest.ui.state["room"]["match_winner"],
                "the match winner seen from the host is the mirror of the guest's"
            );
        }
    }

    // Each sim played once per round, and both sims computed the same layout in every round.
    let host_hashes = host_stats.layout_hashes();
    let guest_hashes = guest_stats.layout_hashes();
    assert_eq!(host_hashes.len(), ROUNDS as usize, "host sim plays per round");
    assert_eq!(guest_hashes.len(), ROUNDS as usize, "guest sim plays per round");
    assert_eq!(host_hashes, guest_hashes, "layout hash equal per round");
    assert_eq!(
        *host_stats.last_arm.lock().expect("lock"),
        *guest_stats.last_arm.lock().expect("lock")
    );

    host_sim.abort();
    guest_sim.abort();
    drop(host.ui);
    drop(guest.ui);
    host.handle.shutdown().await;
    guest.handle.shutdown().await;
    relay.shutdown().await;
}

/// The two sides see the same round from opposite positions.
fn check_wins(host: &Value, guest: &Value, round: u64) {
    let hw = &host["room"]["wins"];
    let gw = &guest["room"]["wins"];
    let host_total = hw["me"].as_u64().unwrap_or(0)
        + hw["peer"].as_u64().unwrap_or(0)
        + hw["draws"].as_u64().unwrap_or(0);
    let guest_total = gw["me"].as_u64().unwrap_or(0)
        + gw["peer"].as_u64().unwrap_or(0)
        + gw["draws"].as_u64().unwrap_or(0);
    assert_eq!(host_total, round, "host wins sum to the rounds played: {hw}");
    assert_eq!(guest_total, round, "guest wins sum to the rounds played: {gw}");
    assert_eq!(hw["me"], gw["peer"], "host.me wins == guest.peer wins (round {round})");
    assert_eq!(hw["peer"], gw["me"], "host.peer wins == guest.me wins (round {round})");
    assert_eq!(hw["draws"], gw["draws"], "draws agree (round {round})");
    assert_eq!(host["room"]["round"]["number"], round);
}

/// Returns the winner name as seen from the other side (`me` <-> `peer`, `draw` stays).
fn match_winner_mirror(name: &Value) -> Value {
    match name.as_str() {
        Some("me") => json!("peer"),
        Some("peer") => json!("me"),
        _ => name.clone(),
    }
}
