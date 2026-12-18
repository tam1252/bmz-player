//! A5, A6, A7 (bms-battle): one relay, two bms-battle apps and two hand-written fake BMZ links
//! (not the sim) drive one round to the end. docs/battle.md 6.3, 8.1.

mod common;

use common::*;
use serde_json::{Value, json};
use std::time::Duration;

/// Judge codes (advancing) of the host and the guest. EX: host 2+2+1+0 = 5, guest 2+1+0+0 = 3.
const CODES_HOST: [u8; 4] = [0, 0, 1, 2];
const CODES_GUEST: [u8; 4] = [0, 1, 2, 3];

/// Proposes round 1 from the host (the picker of round 1) and answers both `query_chart`s.
async fn propose_with_availability(
    host: &mut App,
    guest: &mut App,
    host_has: bool,
    guest_has: bool,
) {
    host.ui.send(json!({"type": "propose"})).await;
    host.ui.wait_for("host proposed", |s| phase(s) == "proposed").await;
    host.bmz.answer_query(host_has).await;
    guest.bmz.answer_query(guest_has).await;
}

/// Runs round 1 from propose to `finished` on both UIs. Returns the `arm` and `start_chart`
/// commands both BMZs received. The judge events are sent on both BMZs; their opponent-side
/// commands stay buffered for the caller to read.
async fn run_round_one(
    host: &mut App,
    guest: &mut App,
    relay_url: &str,
) -> (Value, Value, Value, Value) {
    form_room(&mut host.ui, &mut guest.ui, relay_url).await;
    host.ui
        .wait_for("host sees candidate", |s| {
            s["room"]["candidate"]["sha256"] == chart().sha256.as_str()
        })
        .await;

    propose_with_availability(host, guest, true, true).await;
    host.ui.wait_for("host confirm", |s| phase(s) == "confirm").await;
    guest.ui.wait_for("guest confirm", |s| phase(s) == "confirm").await;

    host.ui.send(json!({"type": "ready", "ready": true})).await;
    guest.ui.send(json!({"type": "ready", "ready": true})).await;

    let arm_host = host.bmz.expect_type("arm").await;
    let arm_guest = guest.bmz.expect_type("arm").await;
    let start_host = host.bmz.accept_start().await;
    let start_guest = guest.bmz.accept_start().await;

    host.bmz.play_body(1, &CODES_HOST).await;
    guest.bmz.play_body(1, &CODES_GUEST).await;

    host.ui.wait_for("host finished", |s| phase(s) == "finished").await;
    guest.ui.wait_for("guest finished", |s| phase(s) == "finished").await;
    (arm_host, arm_guest, start_host, start_guest)
}

#[tokio::test]
async fn one_round_arms_both_sides_with_one_seed_and_starts_both() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;

    let (arm_host, arm_guest, start_host, start_guest) =
        run_round_one(&mut host, &mut guest, &relay_url).await;

    // A5: both sides are armed with the same seed (and bms_random_seed) ...
    assert_eq!(arm_host["seed"], arm_guest["seed"], "arm seeds differ");
    assert_eq!(arm_host["bms_random_seed"], arm_guest["bms_random_seed"]);
    let seed = arm_host["seed"].as_u64().expect("seed is a number");
    assert!(seed < (1 << 48), "seed is 48 bits");
    // ... and start_chart reaches both BMZs for the proposed chart.
    assert_eq!(start_host["sha256"], chart().sha256.as_str());
    assert_eq!(start_guest["sha256"], chart().sha256.as_str());

    // The round ends with the score: host EX 5 beats guest EX 3.
    let host_round = host.ui.state["room"].clone();
    assert_eq!(host_round["wins"]["me"], 1);
    assert_eq!(host_round["wins"]["peer"], 0);
    assert_eq!(host_round["round"]["winner"], "me");
    assert_eq!(guest.ui.state["room"]["wins"]["peer"], 1);
    assert_eq!(guest.ui.state["room"]["round"]["winner"], "peer");
    assert_eq!(host.ui.state["room"]["history"][0]["me_ex"], 5);
    assert_eq!(host.ui.state["room"]["history"][0]["peer_ex"], 3);

    // Finished: both BMZs are disarmed and their opponent display is closed.
    host.bmz.expect_type("disarm").await;
    guest.bmz.expect_type("disarm").await;
    host.bmz.expect_type("opponent_end").await;
    guest.bmz.expect_type("opponent_end").await;

    // "次の曲へ" on both sides returns to Idle with round 2.
    host.ui.send(json!({"type": "next_round"})).await;
    guest.ui.send(json!({"type": "next_round"})).await;
    host.ui
        .wait_for("host idle round 2", |s| phase(s) == "idle" && s["room"]["round"]["number"] == 2)
        .await;
    guest
        .ui
        .wait_for("guest idle round 2", |s| phase(s) == "idle" && s["room"]["round"]["number"] == 2)
        .await;

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

#[tokio::test]
async fn judges_of_one_side_arrive_as_opponent_judges_on_the_other_link() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;

    run_round_one(&mut host, &mut guest, &relay_url).await;

    // A6: the guest's judgements arrive on the host's link, and the host's on the guest's link,
    // with the same codes (advancing judgements only, the empty POOR is not sent).
    let (total_for_host, codes_for_host) = host.bmz.opponent_codes(CODES_GUEST.len()).await;
    assert_eq!(total_for_host, CODES_GUEST.len() as u32, "opponent_begin total_notes");
    assert_eq!(codes_for_host, CODES_GUEST.to_vec(), "host sees the guest's codes");

    let (total_for_guest, codes_for_guest) = guest.bmz.opponent_codes(CODES_HOST.len()).await;
    assert_eq!(total_for_guest, CODES_HOST.len() as u32, "opponent_begin total_notes");
    assert_eq!(codes_for_guest, CODES_HOST.to_vec(), "guest sees the host's codes");

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

#[tokio::test]
async fn round_does_not_reach_confirm_when_one_side_lacks_the_chart_and_cancel_returns_to_idle() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;

    form_room(&mut host.ui, &mut guest.ui, &relay_url).await;
    host.ui
        .wait_for("host sees candidate", |s| {
            s["room"]["candidate"]["sha256"] == chart().sha256.as_str()
        })
        .await;

    // The guest's BMZ does not have the chart.
    propose_with_availability(&mut host, &mut guest, true, false).await;

    // Both sides show the missing availability, and neither side moves on.
    host.ui
        .wait_for("host sees peer lacks chart", |s| s["room"]["round"]["have"]["peer"] == false)
        .await;
    guest.ui.wait_for("guest sees own lack", |s| s["room"]["round"]["have"]["me"] == false).await;
    let seen_host = host.ui.observe(Duration::from_millis(400)).await;
    let seen_guest = guest.ui.observe(Duration::from_millis(100)).await;
    for state in seen_host.iter().chain(std::iter::once(&host.ui.state)) {
        assert!(
            !matches!(phase(state), "confirm" | "countdown" | "playing"),
            "host left proposed: {state}"
        );
    }
    for state in seen_guest.iter().chain(std::iter::once(&guest.ui.state)) {
        assert!(
            !matches!(phase(state), "confirm" | "countdown" | "playing"),
            "guest left proposed: {state}"
        );
    }
    assert_eq!(phase(&host.ui.state), "proposed");
    assert_eq!(phase(&guest.ui.state), "proposed");

    // No ready, arm or start_chart is sent while the round is not confirmed.
    let late = guest.bmz.collect_for(Duration::from_millis(100)).await;
    assert!(
        late.iter().all(|v| v["type"] != "arm" && v["type"] != "start_chart"),
        "no arm/start_chart before confirm: {late:?}"
    );

    // Cancel by the picker returns both sides to Idle.
    host.ui.send(json!({"type": "cancel"})).await;
    host.ui.wait_for("host idle", |s| phase(s) == "idle").await;
    guest.ui.wait_for("guest idle", |s| phase(s) == "idle").await;

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}
