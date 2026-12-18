//! B7 to B16 of docs/battle-arena.md section 18: the round flow of an arena room (section 13),
//! run by several bms-battle tools against one relay. Some players are simulated BMZ (`sim`),
//! others are fake BMZ the test drives step by step (`FakeBmz`). Ranks, firsts and the seats in
//! the messages are read from the `/ui` state and from what the fake BMZ receives.
//! The state and the UI shape of the arena (B17, B19 to B22) are in `arena_state.rs`.

mod common;

use bms_battle_proto::LinkEvent;
use common::arena::*;
use common::{phase, start_relay};
use serde_json::{Value, json};
use std::time::Duration;

/// The rank of every player of a finished round is the competition rank of its EX score
/// (docs/battle-arena.md 2.3), and the firsts of the match are the players with rank 1.
fn assert_final_ranks(state: &Value) {
    let players = state["room"]["round"]["players"].as_array().expect("players");
    let values: Vec<(u64, u64)> = players
        .iter()
        .map(|p| (p["seat"].as_u64().expect("seat"), p["ex"].as_u64().expect("ex")))
        .collect();
    for (seat, rank) in expected_ranks(&values) {
        assert_eq!(by_seat(&state["room"]["round"]["players"], seat)["rank"], rank, "{state}");
    }
}

/// The firsts of the match after its first round: one per first place of that round (a tie
/// gives one to each).
fn assert_firsts_after_one_round(state: &Value) {
    let firsts: u64 = state["room"]["members"]
        .as_array()
        .expect("members")
        .iter()
        .map(|m| m["firsts"].as_u64().expect("firsts"))
        .sum();
    let first_places = round_players(state).into_iter().filter(|p| p["rank"] == 1).count();
    assert_eq!(firsts, first_places as u64, "{state}");
}

/// Starts a round: the picker proposes, everyone has the chart, everyone is ready.
async fn start_round(tools: &mut [Tool], picker: usize) {
    wait_candidate(&mut tools[picker]).await;
    propose(&mut tools[picker]).await;
    wait_phase(tools, "confirm").await;
    ready_all(tools).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b7_four_players_play_one_round_to_finished_with_ranks() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let skills = [0.9_f32, 0.6, 0.3, 0.75];
    let mut tools = Vec::new();
    for (i, skill) in skills.iter().enumerate() {
        let skill = *skill;
        tools.push(Tool::simmed_with(&url, &format!("p{}", i + 1), move |o| o.skill = skill).await);
    }
    let code = create_room(&mut tools[0], 4).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 4).await;
    start_round(&mut tools, 0).await;
    wait_phase(&mut tools, "finished").await;

    for tool in tools.iter() {
        let state = &tool.ui.state;
        assert_eq!(state["room"]["round"]["number"], 1, "{state}");
        assert_eq!(round_players(state).len(), 4, "{state}");
        for player in round_players(state) {
            assert_eq!(player["final"], true, "{state}");
            assert!(player["clear"].is_string(), "{state}");
        }
        assert_final_ranks(state);
        assert_firsts_after_one_round(state);
        assert_eq!(state["room"]["history"].as_array().expect("history").len(), 1, "{state}");
    }
    finish_all(tools).await;
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b8_a_player_without_the_chart_watches_and_the_rest_play() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::simmed(&url, "p1").await,
        Tool::simmed(&url, "p2").await,
        Tool::simmed(&url, "p3").await,
        Tool::scripted(&url, "p4", &["query_chart"]).await,
    ];
    let code = create_room(&mut tools[0], 4).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 4).await;
    wait_candidate(&mut tools[0]).await;
    propose(&mut tools[0]).await;
    // p4 has no chart: it answers the query with "not available".
    tools[3].fake().answer_query(false).await;
    wait_phase(&mut tools, "confirm").await;
    ready_all(&mut tools[..3]).await;
    wait_phase(&mut tools, "finished").await;

    for tool in tools.iter() {
        let state = &tool.ui.state;
        let players: Vec<u64> =
            round_players(state).iter().map(|p| p["seat"].as_u64().expect("seat")).collect();
        assert_eq!(players, vec![1, 2, 3], "{state}");
        assert_eq!(by_seat(&state["room"]["members"], 4)["role"], "spectator", "{state}");
    }
    // The spectator's BMZ is not told about the round: no start, no arm, no opponent.
    let msgs = tools[3].fake().take_all_for(Duration::from_millis(200)).await;
    let told: Vec<&Value> = msgs
        .iter()
        .filter(|m| {
            matches!(
                m["type"].as_str(),
                Some("start_chart" | "arm" | "arena_begin" | "opponent_begin" | "opponent_judges")
            )
        })
        .collect();
    assert!(told.is_empty(), "the spectator's BMZ was told: {told:?}");
    finish_all(tools).await;
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b8_only_the_picker_has_the_chart_and_the_round_does_not_go_on() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::simmed(&url, "p1").await,
        Tool::scripted(&url, "p2", &["query_chart"]).await,
        Tool::scripted(&url, "p3", &["query_chart"]).await,
    ];
    let code = create_room(&mut tools[0], 3).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;
    wait_candidate(&mut tools[0]).await;
    propose(&mut tools[0]).await;
    tools[1].fake().answer_query(false).await;
    tools[2].fake().answer_query(false).await;
    wait_phase(&mut tools, "proposed").await;
    // Only the picker has the chart: the round waits for the picker's cancel.
    for tool in tools.iter_mut() {
        tool.ui.observe(Duration::from_millis(1200)).await;
        assert_eq!(phase(&tool.ui.state), "proposed", "{}", tool.ui.state);
    }
    tools[0].ui.send(json!({"type": "cancel"})).await;
    wait_phase(&mut tools, "idle").await;
    finish_all(tools).await;
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b9_host_starts_now_without_the_players_who_are_not_ready() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::simmed(&url, "p1").await,
        Tool::simmed(&url, "p2").await,
        Tool::simmed(&url, "p3").await,
    ];
    let code = create_room(&mut tools[0], 3).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;
    wait_candidate(&mut tools[0]).await;
    propose(&mut tools[0]).await;
    wait_phase(&mut tools, "confirm").await;

    // Only the host is ready: one ready person is not enough to start now.
    tools[0].ui.send(json!({"type": "ready", "ready": true})).await;
    tools[0].ui.wait_for("host ready alone", |s| s["room"]["round"]["ready_count"] == 1).await;
    assert_eq!(tools[0].ui.state["room"]["round"]["can_start_now"], false);
    tools[0].ui.send(json!({"type": "start_now"})).await;
    tools[0].ui.observe(Duration::from_millis(500)).await;
    assert_eq!(phase(&tools[0].ui.state), "confirm", "{}", tools[0].ui.state);

    // Seat 2 is ready too: two ready people, the host among them.
    tools[1].ui.send(json!({"type": "ready", "ready": true})).await;
    tools[0]
        .ui
        .wait_for("two ready", |s| {
            s["room"]["round"]["ready_count"] == 2 && s["room"]["round"]["can_start_now"] == true
        })
        .await;
    // Seat 3 is not ready; the host starts with seats 1 and 2.
    tools[0].ui.send(json!({"type": "start_now"})).await;
    wait_phase(&mut tools, "finished").await;

    for tool in tools.iter() {
        let state = &tool.ui.state;
        let players: Vec<u64> =
            round_players(state).iter().map(|p| p["seat"].as_u64().expect("seat")).collect();
        assert_eq!(players, vec![1, 2], "{state}");
        assert_eq!(by_seat(&state["room"]["members"], 3)["role"], "spectator", "{state}");
    }
    finish_all(tools).await;
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b10_picker_rotates_through_the_seats_and_skips_the_empty_one() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = Vec::new();
    for i in 1..=4 {
        tools.push(Tool::simmed(&url, &format!("p{i}")).await);
    }
    let code = create_room(&mut tools[0], 4).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 4).await;
    // Five rounds, so that the rotation is seen after the third one.
    set_settings(&mut tools[0], "rotate", 5).await;

    // Round 1: seat 1 picks.
    start_round(&mut tools, 0).await;
    wait_phase(&mut tools, "finished").await;
    next_round_all(&mut tools).await;
    wait_phase(&mut tools, "idle").await;
    for tool in tools.iter() {
        assert_eq!(tool.ui.state["room"]["picker"], 2, "{}", tool.ui.state);
    }

    // Seat 3 leaves between rounds: the picker after seat 2 is seat 4.
    let mut leaver = tools.remove(2);
    leaver.ui.send(json!({"type": "leave_room"})).await;
    wait_party(&mut tools, 3).await;
    leaver.finish().await;

    // Round 2: seat 2 picks.
    start_round(&mut tools, 1).await;
    wait_phase(&mut tools, "finished").await;
    next_round_all(&mut tools).await;
    wait_phase(&mut tools, "idle").await;
    for tool in tools.iter() {
        assert_eq!(tool.ui.state["room"]["picker"], 4, "{}", tool.ui.state);
    }

    // Round 3: seat 4 picks, and the rotation goes back to seat 1.
    start_round(&mut tools, 2).await;
    wait_phase(&mut tools, "finished").await;
    next_round_all(&mut tools).await;
    wait_phase(&mut tools, "idle").await;
    for tool in tools.iter() {
        assert_eq!(tool.ui.state["room"]["picker"], 1, "{}", tool.ui.state);
    }
    finish_all(tools).await;
    relay.shutdown().await;
}

/// B11, the staggered release is unit-tested in `session/arena/rank.rs`
/// (`the_release_arrives_everywhere_at_the_same_time`). This is the flow part: the held start is
/// used only when every player has `sync_start`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b11_held_start_is_used_when_every_player_has_sync_start() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::scripted(&url, "p1", &["query_chart", "start_chart", "start_hold"]).await,
        Tool::simmed(&url, "p2").await,
        Tool::simmed(&url, "p3").await,
    ];
    let code = create_room(&mut tools[0], 3).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;
    wait_candidate(&mut tools[0]).await;
    propose(&mut tools[0]).await;
    tools[0].fake().answer_query(true).await;
    wait_phase(&mut tools, "confirm").await;
    ready_all(&mut tools).await;

    let bmz = tools[0].fake();
    let start = bmz.accept_start().await;
    assert_eq!(start["hold"], true, "every player has sync_start: {start}");
    let request_id = start["request_id"].as_u64().expect("request_id");
    bmz.send(&LinkEvent::StartReady { request_id }).await;
    bmz.expect_type("release_start").await;
    play_begin(bmz, 1, &[0, 0, 1, 0]).await;
    play_end(bmz, 1, &[0, 0, 1, 0], 5).await;
    wait_phase(&mut tools, "finished").await;
    finish_all(tools).await;
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b11_held_start_is_not_used_when_one_player_lacks_sync_start() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::scripted(&url, "p1", &["query_chart", "start_chart", "start_hold"]).await,
        Tool::simmed(&url, "p2").await,
        Tool::simmed_with(&url, "p3", |o| o.start_hold = false).await,
    ];
    let code = create_room(&mut tools[0], 3).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;
    wait_candidate(&mut tools[0]).await;
    propose(&mut tools[0]).await;
    tools[0].fake().answer_query(true).await;
    wait_phase(&mut tools, "confirm").await;
    ready_all(&mut tools).await;

    let bmz = tools[0].fake();
    let start = bmz.accept_start().await;
    assert_eq!(start["hold"], false, "seat 3 lacks sync_start: {start}");
    play_begin(bmz, 1, &[0, 0, 1, 0]).await;
    play_end(bmz, 1, &[0, 0, 1, 0], 5).await;
    wait_phase(&mut tools, "finished").await;
    finish_all(tools).await;
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b12_a_player_who_leaves_mid_play_keeps_its_value_and_the_round_ends() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::simmed(&url, "p1").await,
        Tool::simmed(&url, "p2").await,
        Tool::scripted(&url, "p3", &[]).await,
    ];
    let code = create_room(&mut tools[0], 3).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;
    start_round(&mut tools, 0).await;
    wait_started(&mut tools[2]).await;
    // p3 plays 9 EX worth of judges and then leaves before its result.
    let codes = [0_u8, 0, 1, 0, 0];
    play_begin(tools[2].fake(), 1, &codes).await;
    tools[0]
        .ui
        .wait_for_within(LONG, "p3 value on p1", |s| {
            s["room"]["round"]["players"]
                .as_array()
                .is_some_and(|ps| ps.iter().any(|p| p["seat"] == 3 && p["ex"] == 9))
        })
        .await;
    tools[2].ui.send(json!({"type": "leave_room"})).await;
    wait_phase(&mut tools[..2], "finished").await;

    for tool in tools[..2].iter() {
        let state = &tool.ui.state;
        let p3 = by_seat(&state["room"]["round"]["players"], 3);
        assert_eq!(p3["ex"], 9, "{state}");
        assert_eq!(p3["left"], true, "{state}");
        assert_eq!(p3["final"], true, "{state}");
        assert_eq!(p3["clear"], "failed", "{state}");
        assert_final_ranks(state);
        assert!(
            state["room"]["members"].as_array().expect("members").iter().all(|m| m["seat"] != 3)
        );
    }
    finish_all(tools).await;
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b13_host_leaves_while_idle_and_the_smallest_seat_becomes_host() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::simmed(&url, "p1").await,
        Tool::simmed(&url, "p2").await,
        Tool::simmed(&url, "p3").await,
    ];
    let code = create_room(&mut tools[0], 3).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;
    let mut host = tools.remove(0);
    host.ui.send(json!({"type": "leave_room"})).await;
    wait_party(&mut tools, 2).await;
    host.finish().await;
    for tool in tools.iter_mut() {
        tool.ui.wait_for("host is seat 2", |s| s["room"]["arena"]["host"] == 2).await;
    }
    finish_all(tools).await;
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b13_host_leaves_during_confirm_and_the_round_goes_back_to_idle() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::simmed(&url, "p1").await,
        Tool::simmed(&url, "p2").await,
        Tool::simmed(&url, "p3").await,
    ];
    let code = create_room(&mut tools[0], 3).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;
    wait_candidate(&mut tools[0]).await;
    propose(&mut tools[0]).await;
    wait_phase(&mut tools, "confirm").await;

    let mut host = tools.remove(0);
    host.ui.send(json!({"type": "leave_room"})).await;
    wait_party(&mut tools, 2).await;
    host.finish().await;
    wait_phase(&mut tools, "idle").await;
    for tool in tools.iter_mut() {
        assert_eq!(tool.ui.state["room"]["arena"]["host"], 2, "{}", tool.ui.state);
    }
    finish_all(tools).await;
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b14_late_joiner_gets_the_round_and_the_firsts_and_plays_from_the_next_round() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::simmed(&url, "p1").await,
        Tool::simmed(&url, "p2").await,
        Tool::scripted(&url, "p3", &[]).await,
    ];
    let code = create_room(&mut tools[0], 4).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;

    // Round 1: seat 1 picks, everyone plays.
    start_round(&mut tools, 0).await;
    wait_started(&mut tools[2]).await;
    play_all(tools[2].fake(), 1, &[0, 0, 1, 0]).await;
    wait_phase(&mut tools, "finished").await;
    next_round_all(&mut tools).await;
    wait_phase(&mut tools, "idle").await;

    // Round 2: seat 2 picks. Seat 3 plays by hand and does not end its play yet, so the round
    // is still running when the late joiner comes in.
    start_round(&mut tools, 1).await;
    wait_started(&mut tools[2]).await;
    play_begin(tools[2].fake(), 2, &[0, 1, 0]).await;
    tools[0].ui.wait_for_within(LONG, "round 2 playing", |s| phase(s) == "playing").await;

    let mut late = Tool::simmed(&url, "p4").await;
    join_room(&mut late, &code).await;
    late.ui
        .wait_for_within(LONG, "late joiner gets round 2", |s| {
            s["room"]["round"]["number"] == 2 && phase(s) == "playing"
        })
        .await;
    {
        let state = &late.ui.state;
        // The scores of the round in progress are not shown to the late joiner.
        assert_eq!(state["room"]["round"]["players"], json!([]), "{state}");
        assert_eq!(state["room"]["round"]["rival"], Value::Null, "{state}");
        assert_eq!(state["room"]["round"]["diff"], Value::Null, "{state}");
        assert_eq!(by_seat(&state["room"]["members"], 4)["role"], "spectator", "{state}");
        // The firsts are the ones of the host.
        let host_members = tools[0].ui.state["room"]["members"].clone();
        let late_members = state["room"]["members"].clone();
        let mut total = 0;
        for seat in [1_u64, 2, 3] {
            let host_firsts = by_seat(&host_members, seat)["firsts"].as_u64().expect("firsts");
            assert_eq!(by_seat(&late_members, seat)["firsts"], host_firsts, "seat {seat}");
            total += host_firsts;
        }
        assert!(total >= 1, "round 1 has a first place: {host_members}");
    }

    // Round 2 ends; the late joiner is not a player of it.
    play_end(tools[2].fake(), 2, &[0, 1, 0], 5).await;
    wait_phase(&mut tools, "finished").await;
    next_round_all(&mut tools).await;
    wait_phase(&mut tools, "idle").await;

    // Round 3: seat 3 picks; the late joiner takes part from this one.
    wait_candidate(&mut tools[2]).await;
    propose(&mut tools[2]).await;
    wait_phase(&mut tools, "confirm").await;
    late.ui.wait_for_within(LONG, "late joiner confirm", |s| phase(s) == "confirm").await;
    ready_all(&mut tools).await;
    late.ui.send(json!({"type": "ready", "ready": true})).await;
    wait_started(&mut tools[2]).await;
    play_all(tools[2].fake(), 3, &[1, 0, 0]).await;
    wait_phase(&mut tools, "finished").await;
    late.ui.wait_for_within(LONG, "late joiner finished", |s| phase(s) == "finished").await;

    let state = &late.ui.state;
    assert_eq!(state["room"]["round"]["number"], 3, "{state}");
    let players: Vec<u64> =
        round_players(state).iter().map(|p| p["seat"].as_u64().expect("seat")).collect();
    assert_eq!(players, vec![1, 2, 3, 4], "{state}");
    assert_eq!(by_seat(&state["room"]["members"], 4)["role"], "player", "{state}");
    assert_final_ranks(state);

    finish_all(tools).await;
    late.finish().await;
    relay.shutdown().await;
}

/// Messages of a fake BMZ in an arena room with three players that has the `arena` capability:
/// `arena_begin` first, then the judges of the other players with their seat, and `arena_end`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b15_three_players_with_arena_get_arena_begin_and_seated_judges() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::scripted(&url, "p1", &["arena"]).await,
        Tool::simmed(&url, "p2").await,
        Tool::simmed(&url, "p3").await,
    ];
    let code = create_room(&mut tools[0], 3).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;
    start_round(&mut tools, 0).await;
    wait_started(&mut tools[0]).await;

    let bmz = tools[0].fake();
    let begin = bmz.expect_type("arena_begin").await;
    assert_eq!(begin["self_seat"], 1, "{begin}");
    let peers: Vec<u64> = begin["players"]
        .as_array()
        .expect("players")
        .iter()
        .map(|p| p["seat"].as_u64().expect("seat"))
        .collect();
    assert_eq!(peers, vec![2, 3], "{begin}");
    play_all(bmz, 1, &[0, 0, 1, 0]).await;
    wait_phase(&mut tools, "finished").await;

    let msgs = tools[0].fake().take_all_for(Duration::from_millis(300)).await;
    assert!(msgs.iter().any(|m| m["type"] == "arena_end"), "{msgs:?}");
    assert!(!msgs.iter().any(|m| m["type"] == "opponent_begin"), "{msgs:?}");
    let judges: Vec<&Value> = msgs.iter().filter(|m| m["type"] == "opponent_judges").collect();
    assert!(!judges.is_empty(), "no judges of the other players: {msgs:?}");
    for judge in &judges {
        assert!(judge["seat"] == 2 || judge["seat"] == 3, "{judge}");
    }
    for seat in [2, 3] {
        assert!(judges.iter().any(|j| j["seat"] == seat), "no judges of seat {seat}");
    }
    finish_all(tools).await;
    relay.shutdown().await;
}

/// With exactly two players in a room of three (the third has no chart and watches), the BMZ
/// gets the 1v1 messages, without `seat`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b15_two_players_in_an_arena_room_get_the_one_versus_one_messages() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::scripted(&url, "p1", &["opponent", "arena"]).await,
        Tool::simmed(&url, "p2").await,
        Tool::scripted(&url, "p3", &["query_chart"]).await,
    ];
    let code = create_room(&mut tools[0], 3).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;
    wait_candidate(&mut tools[0]).await;
    propose(&mut tools[0]).await;
    tools[2].fake().answer_query(false).await;
    wait_phase(&mut tools, "confirm").await;
    ready_all(&mut tools[..2]).await;
    wait_started(&mut tools[0]).await;
    play_all(tools[0].fake(), 1, &[0, 0, 1, 0]).await;
    wait_phase(&mut tools[..2], "finished").await;

    let msgs = tools[0].fake().take_all_for(Duration::from_millis(300)).await;
    assert!(!msgs.iter().any(|m| m["type"] == "arena_begin"), "{msgs:?}");
    assert!(msgs.iter().any(|m| m["type"] == "opponent_begin"), "{msgs:?}");
    let judges: Vec<&Value> = msgs.iter().filter(|m| m["type"] == "opponent_judges").collect();
    assert!(!judges.is_empty(), "{msgs:?}");
    assert!(judges.iter().all(|j| j.get("seat").is_none()), "{judges:?}");
    finish_all(tools).await;
    relay.shutdown().await;
}

/// Three players, but the BMZ has no `arena` capability: nothing about the opponents is sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b15_three_players_without_arena_get_nothing_about_the_opponents() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::scripted(&url, "p1", &[]).await,
        Tool::simmed(&url, "p2").await,
        Tool::simmed(&url, "p3").await,
    ];
    let code = create_room(&mut tools[0], 3).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;
    start_round(&mut tools, 0).await;
    wait_started(&mut tools[0]).await;
    play_all(tools[0].fake(), 1, &[0, 0, 1, 0]).await;
    wait_phase(&mut tools, "finished").await;

    let msgs = tools[0].fake().take_all_for(Duration::from_millis(300)).await;
    let about_opponents: Vec<&Value> = msgs
        .iter()
        .filter(|m| {
            m["type"].as_str().is_some_and(|ty| {
                ty.starts_with("arena_") || ty.starts_with("opponent_") || ty == "arena_end"
            })
        })
        .collect();
    assert!(about_opponents.is_empty(), "{about_opponents:?}");
    finish_all(tools).await;
    relay.shutdown().await;
}

/// B16: tied first places give one first each; the champions can be several.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b16_tied_first_places_each_get_a_first_and_champions_can_be_several() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::scripted(&url, "p1", &[]).await,
        Tool::scripted(&url, "p2", &[]).await,
        Tool::scripted(&url, "p3", &[]).await,
    ];
    let code = create_room(&mut tools[0], 3).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;
    // One round: the match ends after it.
    set_settings(&mut tools[0], "rotate", 1).await;
    start_round(&mut tools, 0).await;

    // EX: seats 1 and 2 tie at 6, seat 3 has 3.
    let plays: [&[u8]; 3] = [&[0, 0, 0], &[0, 0, 0], &[1, 1, 1]];
    for (tool, codes) in tools.iter_mut().zip(plays) {
        wait_started(tool).await;
        play_all(tool.fake(), 1, codes).await;
    }
    wait_phase(&mut tools, "finished").await;

    for tool in tools.iter() {
        let state = &tool.ui.state;
        assert_final_ranks(state);
        assert_eq!(by_seat(&state["room"]["round"]["players"], 1)["rank"], 1, "{state}");
        assert_eq!(by_seat(&state["room"]["round"]["players"], 2)["rank"], 1, "{state}");
        assert_eq!(by_seat(&state["room"]["round"]["players"], 3)["rank"], 3, "{state}");
        assert_eq!(by_seat(&state["room"]["members"], 1)["firsts"], 1, "{state}");
        assert_eq!(by_seat(&state["room"]["members"], 2)["firsts"], 1, "{state}");
        assert_eq!(by_seat(&state["room"]["members"], 3)["firsts"], 0, "{state}");
        assert_eq!(state["room"]["champions"], json!(["p1", "p2"]), "{state}");
    }
    finish_all(tools).await;
    relay.shutdown().await;
}

/// B16 (13.7): the firsts belong to the people in the room. A leaver's count is dropped, and a
/// newcomer on the same seat starts at zero. The history keeps the leaver's name and rank.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b16_firsts_of_a_leaver_are_dropped_and_a_newcomer_on_its_seat_starts_at_zero() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::scripted(&url, "p1", &[]).await,
        Tool::scripted(&url, "p2", &[]).await,
        Tool::scripted(&url, "p3", &[]).await,
    ];
    let code = create_room(&mut tools[0], 3).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;
    start_round(&mut tools, 0).await;
    let plays: [&[u8]; 3] = [&[0, 0, 0], &[0, 0, 0], &[1, 1, 1]];
    for (tool, codes) in tools.iter_mut().zip(plays) {
        wait_started(tool).await;
        play_all(tool.fake(), 1, codes).await;
    }
    wait_phase(&mut tools, "finished").await;
    assert_eq!(by_seat(&tools[0].ui.state["room"]["members"], 2)["firsts"], 1);

    // Seat 2 (p2, one first) leaves after the round.
    let mut leaver = tools.remove(1);
    leaver.ui.send(json!({"type": "leave_room"})).await;
    wait_party(&mut tools, 2).await;
    leaver.finish().await;

    // A newcomer takes seat 2.
    let mut newcomer = Tool::simmed(&url, "p4").await;
    join_room(&mut newcomer, &code).await;
    newcomer
        .ui
        .wait_for("newcomer on seat 2", |s| {
            s["room"]["members"].as_array().is_some_and(|m| m.len() == 3)
        })
        .await;
    tools.push(newcomer);
    wait_party(&mut tools, 3).await;

    for tool in tools.iter() {
        let state = &tool.ui.state;
        let seat2 = by_seat(&state["room"]["members"], 2);
        assert_eq!(seat2["name"], "p4", "{state}");
        assert_eq!(seat2["firsts"], 0, "{state}");
        assert_eq!(by_seat(&state["room"]["members"], 1)["firsts"], 1, "{state}");
        assert_eq!(by_seat(&state["room"]["members"], 3)["firsts"], 0, "{state}");
    }
    // The tools that were in the room during round 1 keep the history with the leaver's name
    // and rank. (Whether a newcomer sees the past rounds is not in the spec; it is not checked.)
    for tool in tools[..2].iter() {
        let state = &tool.ui.state;
        let left = by_seat(&state["room"]["history"][0]["players"], 2);
        assert_eq!(left["name"], "p2", "{state}");
        assert_eq!(left["rank"], 1, "{state}");
    }
    finish_all(tools).await;
    relay.shutdown().await;
}

/// B9 (docs/battle-arena.md 13.2, 14.3): the host has no chart and is not ready itself, while
/// two others are ready. The host can start now; it watches the round, the others play.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b9_host_without_the_chart_can_start_now_when_two_others_are_ready() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::scripted(&url, "p1", &["query_chart"]).await,
        Tool::simmed(&url, "p2").await,
        Tool::simmed(&url, "p3").await,
        Tool::simmed(&url, "p4").await,
    ];
    let code = create_room(&mut tools[0], 4).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 4).await;

    // Round 1: the host picks, has the chart and plays it.
    wait_candidate(&mut tools[0]).await;
    propose(&mut tools[0]).await;
    tools[0].fake().answer_query(true).await;
    wait_phase(&mut tools, "confirm").await;
    ready_all(&mut tools).await;
    wait_started(&mut tools[0]).await;
    play_all(tools[0].fake(), 1, &[0, 0, 1, 0]).await;
    wait_phase(&mut tools, "finished").await;
    next_round_all(&mut tools).await;
    wait_phase(&mut tools, "idle").await;

    // Round 2: seat 2 picks; the host does not have the chart.
    wait_candidate(&mut tools[1]).await;
    propose(&mut tools[1]).await;
    tools[0].fake().answer_query(false).await;
    wait_phase(&mut tools, "confirm").await;
    tools[1].ui.send(json!({"type": "ready", "ready": true})).await;
    tools[2].ui.send(json!({"type": "ready", "ready": true})).await;
    tools[0]
        .ui
        .wait_for("host can start now without being ready", |s| {
            s["room"]["round"]["can_start_now"] == true && s["room"]["round"]["ready_count"] == 2
        })
        .await;
    assert_eq!(by_seat(&tools[0].ui.state["room"]["members"], 1)["ready"], false);
    tools[0].ui.send(json!({"type": "start_now"})).await;
    wait_phase(&mut tools, "finished").await;

    for tool in tools.iter() {
        let state = &tool.ui.state;
        let players: Vec<u64> =
            round_players(state).iter().map(|p| p["seat"].as_u64().expect("seat")).collect();
        assert_eq!(players, vec![2, 3], "{state}");
        assert_eq!(by_seat(&state["room"]["members"], 1)["role"], "spectator", "{state}");
        assert_eq!(by_seat(&state["room"]["members"], 4)["role"], "spectator", "{state}");
    }
    finish_all(tools).await;
    relay.shutdown().await;
}

/// B14 (docs/battle-arena.md 13.7, settled): a player that comes in before the start signal of
/// the round (while it is Proposed or Confirm) watches that round: it has no role of a player,
/// but the scores of the round show; it has no history of the rounds before.
async fn late_join_before_go(before: &str) {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::simmed(&url, "p1").await,
        Tool::scripted(&url, "p2", &["query_chart"]).await,
        Tool::simmed(&url, "p3").await,
    ];
    let code = create_room(&mut tools[0], 4).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 3).await;

    // Round 1: seat 1 picks; seat 2 answers its query and plays.
    wait_candidate(&mut tools[0]).await;
    propose(&mut tools[0]).await;
    tools[1].fake().answer_query(true).await;
    wait_phase(&mut tools, "confirm").await;
    ready_all(&mut tools).await;
    wait_started(&mut tools[1]).await;
    play_all(tools[1].fake(), 1, &[0, 0, 1, 0]).await;
    wait_phase(&mut tools, "finished").await;
    next_round_all(&mut tools).await;
    wait_phase(&mut tools, "idle").await;

    // Round 2: seat 2 picks. In the Proposed case its own query stays open until the late
    // joiner is in; in the Confirm case it is answered before.
    wait_candidate(&mut tools[1]).await;
    propose(&mut tools[1]).await;
    if before == "proposed" {
        wait_phase(&mut tools, "proposed").await;
    } else {
        tools[1].fake().answer_query(true).await;
        wait_phase(&mut tools, "confirm").await;
    }
    let mut late = Tool::simmed(&url, "p4").await;
    join_room(&mut late, &code).await;
    let what = format!("late joiner in round 2 ({before})");
    late.ui
        .wait_for_within(LONG, &what, |s| s["room"]["round"]["number"] == 2 && phase(s) == before)
        .await;
    {
        let state = &late.ui.state;
        assert_eq!(state["room"]["history"], json!([]), "{state}");
        assert_eq!(state["room"]["round"]["players"], json!([]), "{state}");
    }
    if before == "proposed" {
        tools[1].fake().answer_query(true).await;
        wait_phase(&mut tools, "confirm").await;
    }

    // Everyone with the chart is ready; the late joiner has no chart answer, so it cannot be.
    ready_all(&mut tools).await;
    wait_started(&mut tools[1]).await;
    play_all(tools[1].fake(), 2, &[0, 1, 0]).await;
    wait_phase(&mut tools, "finished").await;
    late.ui
        .wait_for_within(LONG, "late joiner sees round 2 finished", |s| phase(s) == "finished")
        .await;

    let state = &late.ui.state;
    assert_eq!(state["room"]["round"]["number"], 2, "{state}");
    let host = &tools[0].ui.state;
    let players: Vec<u64> =
        round_players(state).iter().map(|p| p["seat"].as_u64().expect("seat")).collect();
    assert_eq!(players, vec![1, 2, 3], "{state}");
    for seat in [1_u64, 2, 3] {
        let seen = by_seat(&state["room"]["round"]["players"], seat)["ex"].clone();
        assert_eq!(seen, by_seat(&host["room"]["round"]["players"], seat)["ex"], "seat {seat}");
    }
    assert_eq!(by_seat(&state["room"]["members"], 4)["role"], "spectator", "{state}");
    assert_eq!(state["room"]["round"]["rival"], Value::Null, "{state}");
    // Only the round it watched can be in its history; none of the rounds before.
    for entry in state["room"]["history"].as_array().expect("history") {
        assert_eq!(entry["number"], 2, "{state}");
    }
    finish_all(tools).await;
    late.finish().await;
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b14_late_joiner_while_proposed_watches_the_round_with_its_scores() {
    late_join_before_go("proposed").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b14_late_joiner_while_confirm_watches_the_round_with_its_scores() {
    late_join_before_go("confirm").await;
}
