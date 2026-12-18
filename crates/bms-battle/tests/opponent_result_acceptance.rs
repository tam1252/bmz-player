//! docs/battle.md 13.5 G1 (bms-battle): when the peer's `result` arrives, the peer's clear lamp
//! goes out once on this app's own link as `opponent_result { clear }`. Two fake BMZs and one
//! relay play a round as in round_e2e.rs / remote_opponent_acceptance.rs.

mod common;

use common::*;
use serde_json::{Value, json};
use std::time::Duration;

const CODES_HOST: [u8; 4] = [0, 0, 1, 2];
const CODES_GUEST: [u8; 4] = [0, 1, 2, 3];
/// Distinct lamps, so that a forwarded value cannot be mistaken for the own one.
const HOST_CLEAR: u8 = 3;
const GUEST_CLEAR: u8 = 8;

/// The same round-one sequence as remote_opponent_acceptance.rs, up to `finished` on both sides.
async fn run_round_one(host: &mut App, guest: &mut App, relay_url: &str) {
    form_room(&mut host.ui, &mut guest.ui, relay_url).await;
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
    host.bmz.expect_type("arm").await;
    guest.bmz.expect_type("arm").await;
    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    host.bmz.play_body_with_clear(1, &CODES_HOST, HOST_CLEAR).await;
    guest.bmz.play_body_with_clear(1, &CODES_GUEST, GUEST_CLEAR).await;
    host.ui.wait_for("host finished", |s| phase(s) == "finished").await;
    guest.ui.wait_for("guest finished", |s| phase(s) == "finished").await;
}

fn results_of(frames: &[Value]) -> Vec<&Value> {
    frames.iter().filter(|v| v["type"] == "opponent_result").collect()
}

#[tokio::test]
async fn g1_peer_result_reaches_own_link_as_opponent_result_with_the_peer_lamp() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;

    run_round_one(&mut host, &mut guest, &relay_url).await;

    // The guest sends clear 8 (FULL COMBO) in its `result`; the host sends 3.
    let host_link = host.bmz.take_all_for(Duration::from_millis(300)).await;
    let results = results_of(&host_link);
    assert_eq!(results.len(), 1, "exactly one opponent_result on the host link: {host_link:?}");
    assert_eq!(results[0]["clear"], GUEST_CLEAR, "the peer's lamp is forwarded: {}", results[0]);

    // The guest link gets the host lamp (HOST_CLEAR).
    let guest_link = guest.bmz.take_all_for(Duration::from_millis(300)).await;
    let guest_results = results_of(&guest_link);
    assert_eq!(guest_results.len(), 1, "guest link: {guest_link:?}");
    assert_eq!(guest_results[0]["clear"], HOST_CLEAR);

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}
