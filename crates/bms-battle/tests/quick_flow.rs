//! docs/battle.md 19.6 (Q1 to Q9): fewer operations per round. Driven through the `/ui` and
//! `/link` sockets like the other end-to-end tests: `propose` with `ready`, no automatic ready
//! for the non-picker, the automatic next round, and a whole match from `propose`
//! commands alone. Q10 and Q11 are screen behaviour and are not covered here.

mod common;

use bms_battle::config::Config;
use bms_battle::sim::{self, SimOptions, SimStats};
use bms_battle_proto::LinkEvent;
use common::tunnel::TempDir;
use common::*;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const LONG: Duration = Duration::from_secs(30);
/// How long to watch that nothing changes.
const QUIET: Duration = Duration::from_millis(400);
const ROUNDS: u64 = 3;

/// Judge codes (advancing) of the host and the guest, as in round_e2e.rs.
const CODES_HOST: [u8; 4] = [0, 0, 1, 2];
const CODES_GUEST: [u8; 4] = [0, 1, 2, 3];

fn ready_me(state: &Value) -> bool {
    state["room"]["round"]["ready"]["me"] == true
}

fn ready_peer(state: &Value) -> bool {
    state["room"]["round"]["ready"]["peer"] == true
}

fn round_number(state: &Value) -> u64 {
    state["room"]["round"]["number"].as_u64().unwrap_or(0)
}

/// Sets name, relay and `auto_flow` on both UIs, then creates and joins the room.
/// (`common::form_room` turns `auto_flow` off; this one sets it explicitly.)
async fn form_room_with(host: &mut Ui, guest: &mut Ui, relay_url: &str, auto_flow: bool) {
    host.send(json!({"type": "set_config", "name": "host", "relay_url": relay_url, "auto_flow": auto_flow}))
        .await;
    host.send(json!({"type": "create_room"})).await;
    let state = host.wait_for("room code", |s| s["room"]["code"].is_string()).await;
    let code = state["room"]["code"].as_str().expect("code").to_string();

    guest
        .send(json!({"type": "set_config", "name": "guest", "relay_url": relay_url, "auto_flow": auto_flow}))
        .await;
    guest.send(json!({"type": "join_room", "code": code})).await;
    host.wait_for("guest joined", |s| s["room"]["peer"]["name"] == "guest").await;
    guest.wait_for("guest in room", |s| s["room"]["peer"]["name"] == "host").await;
}

/// The host proposes round 1 (no `ready`), both BMZs answer the chart query, and the host is
/// ready by hand, and so is the guest (19.4: never automatic). Both BMZs play the round and end on `result`. Returns after both UIs `finished`.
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
    guest.ui.wait_for_within(LONG, "guest ready", ready_me).await;

    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    host.bmz.play_body(1, &CODES_HOST).await;
    guest.bmz.play_body(1, &CODES_GUEST).await;

    host.ui.wait_for_within(LONG, "host finished", |s| phase(s) == "finished").await;
    guest.ui.wait_for_within(LONG, "guest finished", |s| phase(s) == "finished").await;
}

// ---------------------------------------------------------------- Q1, Q2: propose carries ready

#[tokio::test]
async fn q1_propose_with_ready_makes_the_proposer_ready_when_confirm_starts() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;
    form_room_with(&mut host.ui, &mut guest.ui, &relay_url, false).await;
    host.ui
        .wait_for("host sees candidate", |s| {
            s["room"]["candidate"]["sha256"] == chart().sha256.as_str()
        })
        .await;

    host.ui.send(json!({"type": "propose", "ready": true})).await;
    host.bmz.answer_query(true).await;
    guest.bmz.answer_query(true).await;

    // The very snapshot that shows `confirm` already has the proposer ready.
    let confirm = host.ui.wait_for("host confirm", |s| phase(s) == "confirm").await;
    assert!(ready_me(&confirm), "proposer is ready in the confirm phase: {confirm}");
    guest.ui.wait_for("ready sent to the peer", ready_peer).await;
    assert!(!ready_me(&guest.ui.state), "the guest did not ask for ready");

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

#[tokio::test]
async fn q1_propose_without_ready_stays_as_before() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;
    form_room_with(&mut host.ui, &mut guest.ui, &relay_url, false).await;
    host.ui
        .wait_for("host sees candidate", |s| {
            s["room"]["candidate"]["sha256"] == chart().sha256.as_str()
        })
        .await;

    host.ui.send(json!({"type": "propose"})).await;
    host.bmz.answer_query(true).await;
    guest.bmz.answer_query(true).await;

    let confirm = host.ui.wait_for("host confirm", |s| phase(s) == "confirm").await;
    assert!(!ready_me(&confirm), "no ready without ready:true: {confirm}");
    let _ = host.ui.observe(QUIET).await;
    assert!(!ready_me(&host.ui.state), "still not ready after a while");
    assert!(!ready_peer(&guest.ui.state), "the peer was not sent a ready");

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

#[tokio::test]
async fn q2_propose_with_ready_does_not_ready_when_the_peer_lacks_the_chart_and_cancel_drops_it() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    // The guest has no chart selected at first.
    guest.bmz.open_select(None).await;
    form_room_with(&mut host.ui, &mut guest.ui, &relay_url, false).await;
    host.ui
        .wait_for("host sees candidate", |s| {
            s["room"]["candidate"]["sha256"] == chart().sha256.as_str()
        })
        .await;

    host.ui.send(json!({"type": "propose", "ready": true})).await;
    host.ui.wait_for("host proposed", |s| phase(s) == "proposed").await;
    host.bmz.answer_query(true).await;
    guest.bmz.answer_query(false).await;
    let _ = host.ui.observe(QUIET).await;
    assert_ne!(phase(&host.ui.state), "confirm", "no confirm without the peer's chart");
    assert!(!ready_me(&host.ui.state), "not ready: {}", host.ui.state);

    // Withdraw. The reservation goes with it.
    host.ui.send(json!({"type": "cancel"})).await;
    host.ui.wait_for("idle after withdraw", |s| phase(s) == "idle").await;

    // The guest now has the chart. A proposal without `ready` must not ready the proposer.
    guest.bmz.send(&LinkEvent::Select { chart: Some(chart()) }).await;
    host.ui.send(json!({"type": "propose"})).await;
    host.ui.wait_for("host proposed again", |s| phase(s) == "proposed").await;
    host.bmz.answer_query(true).await;
    guest.bmz.answer_query(true).await;
    let confirm = host.ui.wait_for("host confirm again", |s| phase(s) == "confirm").await;
    assert!(!ready_me(&confirm), "the withdrawn reservation did not come back: {confirm}");
    let _ = host.ui.observe(QUIET).await;
    assert!(!ready_me(&host.ui.state), "still not ready after a while");

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

// ------------------------------------------------- Q3: no automatic ready (19.4, by hand only)

#[tokio::test]
async fn q3_auto_flow_does_not_ready_the_guest_for_a_chart_the_peer_picked() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;
    form_room_with(&mut host.ui, &mut guest.ui, &relay_url, true).await;
    host.ui
        .wait_for("host sees candidate", |s| {
            s["room"]["candidate"]["sha256"] == chart().sha256.as_str()
        })
        .await;

    // The host (picker of round 1) proposes; the guest's scene is `select` (open_select).
    host.ui.send(json!({"type": "propose"})).await;
    host.ui.wait_for("host proposed", |s| phase(s) == "proposed").await;
    host.bmz.answer_query(true).await;
    guest.bmz.answer_query(true).await;

    guest.ui.wait_for("guest confirm", |s| phase(s) == "confirm").await;
    let _ = guest.ui.observe(QUIET).await;
    assert!(!ready_me(&guest.ui.state), "no automatic ready: {}", guest.ui.state);
    assert!(!ready_peer(&host.ui.state), "the host was not sent a ready");

    guest.ui.send(json!({"type": "ready", "ready": true})).await;
    host.ui.wait_for("ready by hand reached the picker", ready_peer).await;

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

// ------------------------------------------------------------------ Q6: automatic next round (b)

#[tokio::test]
async fn q6_finished_then_select_goes_to_the_next_round_on_both_sides() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;
    form_room_with(&mut host.ui, &mut guest.ui, &relay_url, true).await;

    play_round_one(&mut host, &mut guest).await;

    // Both BMZs ended the round on `result`: nothing moves yet.
    let _ = guest.ui.observe(QUIET).await;
    assert_eq!(phase(&guest.ui.state), "finished");
    assert_eq!(round_number(&guest.ui.state), 1);

    // Each player returns to select, and the round advances by itself.
    guest.bmz.send(&LinkEvent::Scene { scene: "select".to_string() }).await;
    host.bmz.send(&LinkEvent::Scene { scene: "select".to_string() }).await;
    guest
        .ui
        .wait_for_within(LONG, "guest in round 2", |s| phase(s) == "idle" && round_number(s) == 2)
        .await;
    host.ui
        .wait_for_within(LONG, "host in round 2", |s| phase(s) == "idle" && round_number(s) == 2)
        .await;

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

#[tokio::test]
async fn q6_the_last_round_does_not_advance() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;
    form_room_with(&mut host.ui, &mut guest.ui, &relay_url, true).await;
    // One round in the match.
    host.ui.send(json!({"type": "set_settings", "pick": "alternate", "rounds": 1})).await;

    play_round_one(&mut host, &mut guest).await;
    host.ui.wait_for("match winner", |s| s["room"]["match_winner"].is_string()).await;

    guest.bmz.send(&LinkEvent::Scene { scene: "select".to_string() }).await;
    host.bmz.send(&LinkEvent::Scene { scene: "select".to_string() }).await;
    let _ = guest.ui.observe(QUIET).await;
    let _ = host.ui.observe(QUIET).await;
    assert_eq!(
        phase(&guest.ui.state),
        "finished",
        "no next round after the last: {}",
        guest.ui.state
    );
    assert_eq!(round_number(&guest.ui.state), 1);
    assert_eq!(phase(&host.ui.state), "finished");
    assert_eq!(round_number(&host.ui.state), 1);

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

// ------------------------------------------------------------------ Q7: auto_flow off, old files

#[tokio::test]
async fn q7_with_auto_flow_off_the_guest_is_not_readied_and_the_round_does_not_advance() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;
    form_room_with(&mut host.ui, &mut guest.ui, &relay_url, false).await;
    host.ui
        .wait_for("host sees candidate", |s| {
            s["room"]["candidate"]["sha256"] == chart().sha256.as_str()
        })
        .await;

    // Q3 does not happen: the guest is on select, but stays not ready.
    host.ui.send(json!({"type": "propose"})).await;
    host.ui.wait_for("host proposed", |s| phase(s) == "proposed").await;
    host.bmz.answer_query(true).await;
    guest.bmz.answer_query(true).await;
    guest.ui.wait_for("guest confirm", |s| phase(s) == "confirm").await;
    let _ = guest.ui.observe(QUIET).await;
    assert!(!ready_me(&guest.ui.state), "no automatic ready: {}", guest.ui.state);

    // Play the round with everything by hand, then return to select: no next round by itself.
    guest.ui.send(json!({"type": "ready", "ready": true})).await;
    host.ui.send(json!({"type": "ready", "ready": true})).await;
    host.bmz.accept_start().await;
    guest.bmz.accept_start().await;
    host.bmz.play_body(1, &CODES_HOST).await;
    guest.bmz.play_body(1, &CODES_GUEST).await;
    guest.ui.wait_for_within(LONG, "guest finished", |s| phase(s) == "finished").await;
    guest.bmz.send(&LinkEvent::Scene { scene: "select".to_string() }).await;
    let _ = guest.ui.observe(QUIET).await;
    assert_eq!(phase(&guest.ui.state), "finished");
    assert_eq!(round_number(&guest.ui.state), 1, "no next round: {}", guest.ui.state);

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

#[test]
fn q7_a_config_without_auto_flow_reads_as_on_and_is_written_on_save() {
    let dir = TempDir::new("quick-flow-q7");
    let path = dir.path("bms-battle.json");
    std::fs::write(&path, r#"{"name": "me", "relay_url": "ws://relay.invalid/room"}"#)
        .expect("write old config");

    let config = Config::load(&path);
    assert!(config.auto_flow, "a config without auto_flow reads as on");
    assert_eq!(config.name, "me", "the other fields are read as before");

    config.save(&path).expect("save config");
    let text = std::fs::read_to_string(&path).expect("read saved config");
    assert!(text.contains("\"auto_flow\": true"), "auto_flow is written on save: {text}");
}

// ----------------------------------------------------------------- Q8: two sims, ready proposals

/// 2 sims: fixed 1.5 s songs, no ready/next_round from the UI.
fn sim_options(port: u16, name: &str) -> SimOptions {
    let mut opts = SimOptions::new(port);
    opts.name = name.to_string();
    opts.song_duration = Duration::from_millis(1500);
    opts.start_delay = Duration::from_millis(100);
    opts.chart_index = 0;
    opts
}

#[tokio::test]
async fn q8_two_sims_with_auto_flow_finish_three_rounds_from_ready_proposals_only() {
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

    form_room_with(&mut host.ui, &mut guest.ui, &relay_url, true).await;

    for round in 1..=ROUNDS {
        // Alternate: round 1 host, round 2 guest, round 3 host. The picker sends the one command.
        let picker: &mut Ui = if round % 2 == 1 { &mut host.ui } else { &mut guest.ui };
        picker
            .wait_for_within(LONG, "candidate", |s| {
                s["room"]["candidate"]["sha256"].is_string()
                    && phase(s) == "idle"
                    && round_number(s) == round
            })
            .await;
        picker.send(json!({"type": "propose", "ready": true})).await;
        // The other player takes the chart by hand (19.4).
        let other: &mut Ui = if round % 2 == 1 { &mut guest.ui } else { &mut host.ui };
        other.wait_for_within(LONG, "confirm (other)", |s| phase(s) == "confirm").await;
        other.send(json!({"type": "ready", "ready": true})).await;

        let host_state = host
            .ui
            .wait_for_within(LONG, "finished (host)", |s| {
                phase(s) == "finished" && round_number(s) == round
            })
            .await;
        guest
            .ui
            .wait_for_within(LONG, "finished (guest)", |s| {
                phase(s) == "finished" && round_number(s) == round
            })
            .await;

        if round < ROUNDS {
            // Both sides go on to the next round by themselves.
            host.ui
                .wait_for_within(LONG, "round after (host)", |s| {
                    phase(s) == "idle" && round_number(s) == round + 1
                })
                .await;
            guest
                .ui
                .wait_for_within(LONG, "round after (guest)", |s| {
                    phase(s) == "idle" && round_number(s) == round + 1
                })
                .await;
        } else {
            assert!(
                host_state["room"]["match_winner"].is_string(),
                "the host shows the match result: {host_state}"
            );
            guest
                .ui
                .wait_for_within(LONG, "match winner (guest)", |s| {
                    s["room"]["match_winner"].is_string()
                })
                .await;
        }
    }

    let host_hashes = host_stats.layout_hashes();
    let guest_hashes = guest_stats.layout_hashes();
    assert_eq!(host_hashes.len(), ROUNDS as usize, "host sim plays once per round");
    assert_eq!(guest_hashes.len(), ROUNDS as usize, "guest sim plays once per round");
    assert_eq!(host_hashes, guest_hashes, "layout hash equal per round");

    host_sim.abort();
    guest_sim.abort();
    host.handle.shutdown().await;
    guest.handle.shutdown().await;
    relay.shutdown().await;
}

// ------------------------------------------------------------ Q9: mixed ready (the older screen)

#[tokio::test]
async fn q9_a_propose_without_ready_and_manual_ready_finish_a_round() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;
    // auto_flow off: the older screen, with only the manual steps.
    form_room_with(&mut host.ui, &mut guest.ui, &relay_url, false).await;

    play_round_one(&mut host, &mut guest).await;

    let host_state = host.ui.state.clone();
    let guest_state = guest.ui.state.clone();
    assert_eq!(host_state["room"]["history"].as_array().map(Vec::len), Some(1));
    assert_eq!(guest_state["room"]["history"].as_array().map(Vec::len), Some(1));

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}
