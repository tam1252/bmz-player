//! docs/battle.md 19.3 to 19.6 (after f9e559e): a chart that the peer picked is never readied by
//! the tool itself. `auto_flow` only drives the next round (19.4 (b)). Q3, Q5 and Q8 of 19.6, and
//! the arena case of docs/battle-arena.md (ready is always by hand).
//!
//! Q6 and Q7 (the next round with and without `auto_flow`) are covered by `quick_flow.rs`, and
//! `--auto-ready` (the development flag) by `auto_ready.rs`. They are not repeated here.

mod common;

use bms_battle_proto::LinkEvent;
use common::arena::{
    Tool, create_room, finish_all, join_room, propose, ready_all, wait_candidate, wait_party,
    wait_phase, wait_started,
};
use common::{App, chart, phase, start_relay};
use serde_json::{Value, json};
use std::time::Duration;

const LONG: Duration = Duration::from_secs(30);
/// A generous wait in which an automatic ready would have shown up (the auto steps tick in
/// well under a second).
const QUIET: Duration = Duration::from_millis(1500);

fn ready_me(state: &Value) -> bool {
    state["room"]["round"]["ready"]["me"] == true
}

fn ready_peer(state: &Value) -> bool {
    state["room"]["round"]["ready"]["peer"] == true
}

/// The state has no `auto_ready` key on the round (the key is gone, docs/battle.md 19.5).
fn has_auto_ready(state: &Value) -> bool {
    state["room"]["round"].get("auto_ready").is_some()
}

/// Sets name, relay and `auto_flow` on both UIs, then creates and joins the room.
async fn form_room_with(host: &mut App, guest: &mut App, relay_url: &str, auto_flow: bool) {
    host.ui
        .send(json!({"type": "set_config", "name": "host", "relay_url": relay_url, "auto_flow": auto_flow}))
        .await;
    host.ui.send(json!({"type": "create_room"})).await;
    let state = host.ui.wait_for("room code", |s| s["room"]["code"].is_string()).await;
    let code = state["room"]["code"].as_str().expect("code").to_string();

    guest
        .ui
        .send(json!({"type": "set_config", "name": "guest", "relay_url": relay_url, "auto_flow": auto_flow}))
        .await;
    guest.ui.send(json!({"type": "join_room", "code": code})).await;
    host.ui.wait_for("guest joined", |s| s["room"]["peer"]["name"] == "guest").await;
    guest.ui.wait_for("guest in room", |s| s["room"]["peer"]["name"] == "host").await;
}

/// The host (picker of round 1) proposes without `ready`; both BMZs answer that they have the
/// chart. Returns after both UIs show `confirm`. Both scenes are `select` (open_select).
async fn confirm_without_ready(host: &mut App, guest: &mut App, relay_url: &str, auto_flow: bool) {
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;
    form_room_with(host, guest, relay_url, auto_flow).await;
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
}

// ------------------------------------------------------------- 1: Q3 (19.4 (a) is gone)

#[tokio::test]
async fn m1_q3_guest_is_not_readied_by_itself_and_manual_ready_starts_the_round() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    confirm_without_ready(&mut host, &mut guest, &relay_url, true).await;

    // Auto flow is on, the chart is the peer's, and the guest's scene is `select`: still no ready.
    let _ = guest.ui.observe(QUIET).await;
    assert_eq!(phase(&guest.ui.state), "confirm", "round stays in confirm: {}", guest.ui.state);
    assert!(!ready_me(&guest.ui.state), "guest is not ready by itself: {}", guest.ui.state);
    assert!(!has_auto_ready(&guest.ui.state), "no auto_ready key: {}", guest.ui.state);
    let _ = host.ui.observe(QUIET).await;
    assert!(!ready_peer(&host.ui.state), "host was not sent a ready: {}", host.ui.state);

    // The guest presses ready by hand; the host presses ready too; the round starts.
    guest.ui.send(json!({"type": "ready", "ready": true})).await;
    guest.ui.wait_for_within(LONG, "guest ready by hand", ready_me).await;
    host.ui.wait_for_within(LONG, "host sees the guest ready", ready_peer).await;
    host.ui.send(json!({"type": "ready", "ready": true})).await;
    host.ui
        .wait_for_within(LONG, "host countdown or playing", |s| {
            matches!(phase(s), "countdown" | "playing")
        })
        .await;
    guest
        .ui
        .wait_for_within(LONG, "guest countdown or playing", |s| {
            matches!(phase(s), "countdown" | "playing")
        })
        .await;

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

// ------------------------------------------------- 2: Q3 with scene result -> select

#[tokio::test]
async fn m2_q3_scene_result_then_select_during_confirm_does_not_ready_the_guest() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    confirm_without_ready(&mut host, &mut guest, &relay_url, true).await;

    // The guest's BMZ goes to the result screen and back to select, while the round is confirm.
    guest.bmz.send(&LinkEvent::Scene { scene: "result".to_string() }).await;
    let _ = guest.ui.observe(QUIET).await;
    assert!(!ready_me(&guest.ui.state), "not ready on result: {}", guest.ui.state);

    guest.bmz.send(&LinkEvent::Scene { scene: "select".to_string() }).await;
    let _ = guest.ui.observe(QUIET).await;
    assert_eq!(phase(&guest.ui.state), "confirm", "still confirm: {}", guest.ui.state);
    assert!(!ready_me(&guest.ui.state), "not ready on select either: {}", guest.ui.state);
    assert!(!has_auto_ready(&guest.ui.state), "no auto_ready key: {}", guest.ui.state);

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

// ---------------------------------------------------------- 3: Q5 manual ready, then unready

#[tokio::test]
async fn m3_q5_manual_unready_after_manual_ready_stays_not_ready() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    confirm_without_ready(&mut host, &mut guest, &relay_url, true).await;

    guest.ui.send(json!({"type": "ready", "ready": true})).await;
    guest.ui.wait_for_within(LONG, "guest ready", ready_me).await;
    host.ui.wait_for_within(LONG, "host sees ready", ready_peer).await;

    guest.ui.send(json!({"type": "ready", "ready": false})).await;
    guest.ui.wait_for_within(LONG, "guest unready", |s| !ready_me(s)).await;
    host.ui.wait_for_within(LONG, "host sees unready", |s| !ready_peer(s)).await;

    // Stays not ready after a generous wait: nothing re-readies the guest in this round.
    let _ = guest.ui.observe(QUIET).await;
    assert!(!ready_me(&guest.ui.state), "still not ready: {}", guest.ui.state);
    assert_eq!(phase(&guest.ui.state), "confirm", "round stays in confirm");
    let _ = host.ui.observe(QUIET).await;
    assert!(!ready_peer(&host.ui.state), "host still sees the guest not ready");
    assert_eq!(phase(&host.ui.state), "confirm", "round stays in confirm");

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

// ------------------------------------------- 4: 19.3 propose with ready, auto_flow on

#[tokio::test]
async fn m4_19_3_proposer_with_ready_is_ready_at_confirm_without_another_message() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = App::start(200).await;
    let mut guest = App::start(200).await;
    host.bmz.open_select(Some(chart())).await;
    guest.bmz.open_select(Some(chart())).await;
    form_room_with(&mut host, &mut guest, &relay_url, true).await;
    host.ui
        .wait_for("host sees candidate", |s| {
            s["room"]["candidate"]["sha256"] == chart().sha256.as_str()
        })
        .await;

    // Only the proposal: no `ready` is sent after it.
    host.ui.send(json!({"type": "propose", "ready": true})).await;
    host.bmz.answer_query(true).await;
    guest.bmz.answer_query(true).await;

    // The snapshot that shows `confirm` already has the proposer ready (19.3).
    let confirm = host.ui.wait_for("host confirm", |s| phase(s) == "confirm").await;
    assert!(ready_me(&confirm), "proposer is ready at confirm: {confirm}");
    guest.ui.wait_for("ready reached the peer", ready_peer).await;
    assert!(!ready_me(&guest.ui.state), "the guest was not readied by the proposal");

    host.shutdown().await;
    guest.shutdown().await;
    relay.shutdown().await;
}

// ----------------------------------------- 6: arena, three members, non-pickers are not readied

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m6_arena_members_with_the_chart_are_not_readied_and_manual_ready_from_all_starts() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::scripted(&url, "p1", &["query_chart"]).await,
        Tool::scripted(&url, "p2", &["query_chart"]).await,
        Tool::scripted(&url, "p3", &["query_chart"]).await,
    ];
    for tool in tools.iter_mut() {
        tool.ui.send(json!({"type": "set_config", "auto_flow": true})).await;
        let what = format!("{}: auto_flow on", tool.name);
        tool.ui.wait_for(&what, |s| s["config"]["auto_flow"] == true).await;
    }
    let code = create_room(&mut tools[0], 3).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;

    // Seat 1 proposes (no `ready`). Every member has the chart and answers the query.
    wait_candidate(&mut tools[0]).await;
    propose(&mut tools[0]).await;
    for tool in tools.iter_mut() {
        tool.fake().answer_query(true).await;
    }
    wait_phase(&mut tools, "confirm").await;

    // A generous wait, with every scene on `select`: no member is made ready.
    for tool in tools.iter_mut() {
        let _ = tool.ui.observe(QUIET).await;
        let state = tool.ui.state.clone();
        assert_eq!(phase(&state), "confirm", "{}: still confirm: {state}", tool.name);
        assert!(!has_auto_ready(&state), "{}: no auto_ready key: {state}", tool.name);
        assert_eq!(
            state["room"]["round"]["ready_count"], 0,
            "{}: nobody ready: {state}",
            tool.name
        );
        for member in state["room"]["members"].as_array().expect("members") {
            assert_eq!(member["ready"], false, "{}: member not ready: {state}", tool.name);
        }
    }

    // Manual ready from everyone: the round starts.
    ready_all(&mut tools).await;
    for tool in tools.iter_mut() {
        wait_started(tool).await;
    }

    finish_all(tools).await;
    relay.shutdown().await;
}
