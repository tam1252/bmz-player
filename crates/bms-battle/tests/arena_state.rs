//! B17, B19 to B22 of docs/battle-arena.md section 18: the state the UIs read (14.6), the rival
//! and the difference (2.4), the host's "start now", the room capacity and the relay that cannot
//! make an arena room. The round flow itself is in `arena_session.rs`.

mod common;

use common::arena::*;
use common::{configure, form_room, phase, start_relay, start_server};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

/// The keys of an object, sorted.
fn keys_of(value: &Value) -> Vec<String> {
    let mut keys: Vec<String> = value.as_object().expect("object").keys().cloned().collect();
    keys.sort();
    keys
}

/// Asserts that an object has exactly the keys of `expected` (docs/battle-arena.md 14.6).
fn assert_keys(value: &Value, expected: &[&str], what: &str) {
    let mut want: Vec<String> = expected.iter().map(|k| (*k).to_string()).collect();
    want.sort();
    assert_eq!(keys_of(value), want, "keys of {what}: {value}");
}

/// The seat of the player that the rival and difference of `me` are taken against
/// (docs/battle-arena.md 2.4): the best ranked other player; ties go to the smaller seat.
fn expected_rival(me: u64, players: &[(u64, u64)]) -> u64 {
    let ranks = expected_ranks(players);
    ranks
        .iter()
        .filter(|&&(seat, _)| seat != me)
        .map(|&(seat, rank)| (rank, seat))
        .min()
        .expect("another player")
        .1
}

/// A relay that ignores `capacity` (an older relay, docs/battle-arena.md 11.1, case 3): its
/// `created` has no `capacity`, so the tool cannot make an arena room on it.
async fn relay_without_capacity() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { break };
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else { return };
                while let Some(Ok(frame)) = ws.next().await {
                    let Message::Text(text) = frame else { continue };
                    let request: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                    if request["type"] == "create" {
                        let reply = json!({"type": "created", "room": "FAKE01"});
                        if ws.send(Message::Text(reply.to_string())).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    addr
}

/// A relay for B6b: on a `join` it sends the `hello` of seat 1 before the `joined` of the newcomer
/// (the order the relay does not give, docs/battle-arena.md 11.3). The tool must keep that hello
/// and process it after the `joined`.
async fn relay_peer_hello_before_joined() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { break };
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else { return };
                while let Some(Ok(frame)) = ws.next().await {
                    let Message::Text(text) = frame else { continue };
                    let request: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                    if request["type"] != "join" {
                        continue;
                    }
                    let hello = json!({
                        "type": "peer",
                        "from": 1,
                        "data": {
                            "type": "hello",
                            "protocol": bms_battle_proto::PROTOCOL,
                            "version": "fake",
                            "name": "host",
                            "caps": ["sync_start"],
                            "engine": "bmz",
                            "app": "bmz-player"
                        }
                    });
                    let joined = json!({
                        "type": "joined",
                        "room": "FAKE02",
                        "capacity": 3,
                        "you": 2,
                        "members": [{"id": 1, "name": "host"}]
                    });
                    for reply in [hello, joined] {
                        if ws.send(Message::Text(reply.to_string())).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    addr
}

/// B6b: a `hello` that arrives before the `joined` is not lost. The member it describes shows
/// `link` true in the room state of the newcomer, with the name from `joined`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b6b_peer_hello_before_joined_is_kept_and_shows_the_member_linked() {
    let addr = relay_peer_hello_before_joined().await;
    let url = format!("ws://{addr}/room");
    let mut joiner = start_server(0).await;
    configure(&mut joiner.ui, "joiner", &url).await;
    joiner.ui.send(json!({"type": "join_room", "code": "FAKE02"})).await;
    let state = joiner
        .ui
        .wait_for_within(LONG, "joined the fake room", |s| {
            s["room"]["arena"]["me"].is_u64()
                && s["room"]["members"]
                    .as_array()
                    .is_some_and(|list| list.iter().any(|m| m["seat"] == 1 && m["link"] == true))
        })
        .await;
    let host = by_seat(&state["room"]["members"], 1);
    assert_eq!(host["name"], "host", "{state}");
    assert_eq!(host["link"], true, "{state}");
    assert_eq!(state["room"]["arena"]["me"], 2, "{state}");
    joiner.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b17_two_player_room_state_has_no_arena_key() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut host = start_server(0).await;
    let mut guest = start_server(0).await;
    form_room(&mut host.ui, &mut guest.ui, &url).await;

    for state in [&host.ui.state, &guest.ui.state] {
        assert!(state["room"].get("arena").is_none(), "{state}");
        assert!(state["room"]["peer"]["name"].is_string(), "{state}");
    }
    host.handle.shutdown().await;
    guest.handle.shutdown().await;
    relay.shutdown().await;
}

/// B19: the shape of `state.room` of an arena room (docs/battle-arena.md 14.6), read as raw JSON.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b19_arena_room_state_has_the_shape_of_14_6() {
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

    let state = tools[0].ui.state.clone();
    let room = &state["room"];
    assert_keys(
        room,
        &[
            "arena",
            "candidate",
            "champions",
            "code",
            "history",
            "invite",
            "invite_scope",
            "lr2_seed_room",
            "lr2_srandom_room",
            "members",
            "picker",
            "ready_blocked",
            "round",
            "settings",
        ],
        "room",
    );
    assert_keys(&room["arena"], &["capacity", "host", "me"], "arena");
    assert_keys(&room["settings"], &["arrange", "pick", "rounds"], "settings");
    assert_eq!(room["arena"]["capacity"], 3);
    assert_eq!(room["arena"]["host"], 1);
    assert_eq!(room["picker"], 1);
    assert_eq!(room["champions"], Value::Null);
    assert_eq!(room["round"]["phase"], "confirm");
    for member in room["members"].as_array().expect("members") {
        assert_keys(
            member,
            &["firsts", "have", "link", "name", "ready", "role", "seat", "start_ready"],
            "member",
        );
    }
    assert_keys(
        &room["round"],
        &[
            "can_start_now",
            "chart",
            "countdown_ms",
            "diff",
            "judge_lag_ms",
            "manual_start",
            "number",
            "phase",
            "players",
            "ready_count",
            "scores_hidden",
            "rival",
            "same_layout",
            "start_error",
        ],
        "round",
    );
    assert_eq!(room["round"]["diff"], Value::Null);
    assert_eq!(room["round"]["rival"], Value::Null);

    // Finished: the players and the history.
    ready_all(&mut tools).await;
    wait_phase(&mut tools, "finished").await;
    let state = tools[0].ui.state.clone();
    let room = &state["room"];
    let players = room["round"]["players"].as_array().expect("players");
    assert_eq!(players.len(), 3, "{state}");
    for player in players {
        assert_keys(
            player,
            &[
                "arrange",
                "bp",
                "clear",
                "ex",
                "ex_at_my_note",
                "final",
                "gauge",
                "left",
                "max_combo",
                "max_ex",
                "mirror",
                "name",
                "past_notes",
                "playing",
                "rank",
                "seat",
                "total_notes",
            ],
            "player",
        );
        let clear = player["clear"].as_str().expect("clear lamp");
        assert!(
            [
                "no_play",
                "failed",
                "assist_easy",
                "light_assist_easy",
                "easy",
                "normal",
                "hard",
                "ex_hard",
                "full_combo",
                "perfect",
                "max",
            ]
            .contains(&clear),
            "clear {clear}"
        );
    }
    let history = room["history"].as_array().expect("history");
    assert_eq!(history.len(), 1, "{state}");
    assert_keys(&history[0], &["chart", "max_ex", "number", "players"], "history");
    assert_keys(
        &history[0]["players"][0],
        &["arrange", "clear", "ex", "mirror", "name", "rank", "seat"],
        "history player",
    );
    assert!(history[0]["chart"]["sha256"].is_string(), "{state}");
    assert_eq!(room["round"]["phase"], "finished");
    finish_all(tools).await;
    relay.shutdown().await;
}

/// B20: `rival` and `diff` of 2.4, on the final EX scores; a spectator has neither.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b20_rival_and_diff_follow_2_4_and_a_spectator_has_none() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::scripted(&url, "p1", &[]).await,
        Tool::scripted(&url, "p2", &[]).await,
        Tool::scripted(&url, "p3", &[]).await,
        Tool::scripted(&url, "p4", &["query_chart"]).await,
    ];
    let code = create_room(&mut tools[0], 4).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 4).await;
    wait_candidate(&mut tools[0]).await;
    propose(&mut tools[0]).await;
    tools[3].fake().answer_query(false).await;
    wait_phase(&mut tools, "confirm").await;
    ready_all(&mut tools[..3]).await;

    // EX: seat 1 = 8, seat 2 = 6, seat 3 = 4.
    let plays: [&[u8]; 3] = [&[0, 0, 0, 0], &[0, 0, 1, 1], &[1, 1, 1, 1]];
    for (tool, codes) in tools.iter_mut().zip(plays) {
        wait_started(tool).await;
        play_all(tool.fake(), 1, codes).await;
    }
    wait_phase(&mut tools, "finished").await;

    let values = [(1_u64, 8_u64), (2, 6), (3, 4)];
    for tool in tools[..3].iter() {
        let state = &tool.ui.state;
        let me = my_seat(state);
        let my_ex = by_seat(&state["room"]["round"]["players"], me)["ex"].as_u64().expect("ex");
        let rival = expected_rival(me, &values);
        let rival_ex = values.iter().find(|&&(s, _)| s == rival).expect("rival").1;
        assert_eq!(state["room"]["round"]["rival"], rival, "{state}");
        assert_eq!(
            state["room"]["round"]["diff"].as_i64(),
            Some(my_ex as i64 - rival_ex as i64),
            "{state}"
        );
    }
    // Seat 1 is the single first: the rival is seat 2 and the difference is positive.
    assert_eq!(tools[0].ui.state["room"]["round"]["diff"], 2);
    assert_eq!(tools[1].ui.state["room"]["round"]["diff"], -2);
    assert_eq!(tools[2].ui.state["room"]["round"]["diff"], -4);

    let spectator = &tools[3].ui.state;
    assert_eq!(spectator["room"]["round"]["rival"], Value::Null, "{spectator}");
    assert_eq!(spectator["room"]["round"]["diff"], Value::Null, "{spectator}");
    finish_all(tools).await;
    relay.shutdown().await;
}

/// B21: only the host can start now, and a press by anyone else does nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b21_only_the_host_can_start_now_and_others_presses_are_ignored() {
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

    // The host and seat 2 are ready: two people, so the host may start now.
    tools[0].ui.send(json!({"type": "ready", "ready": true})).await;
    tools[1].ui.send(json!({"type": "ready", "ready": true})).await;
    tools[0]
        .ui
        .wait_for("host can start now", |s| s["room"]["round"]["can_start_now"] == true)
        .await;
    tools[1].ui.wait_for("seat 2 is ready", |s| s["room"]["round"]["ready_count"] == 2).await;
    assert_eq!(tools[1].ui.state["room"]["round"]["can_start_now"], false);
    assert_eq!(tools[2].ui.state["room"]["round"]["can_start_now"], false);

    // Seat 2 presses "start now": ignored, the round stays in Confirm.
    tools[1].ui.send(json!({"type": "start_now"})).await;
    tools[2].ui.send(json!({"type": "start_now"})).await;
    for tool in tools.iter_mut() {
        tool.ui.observe(Duration::from_millis(600)).await;
        assert_eq!(phase(&tool.ui.state), "confirm", "{}", tool.ui.state);
    }

    // The host presses it: the round starts with the two ready people.
    tools[0].ui.send(json!({"type": "start_now"})).await;
    wait_phase(&mut tools, "finished").await;
    for tool in tools.iter() {
        let players: Vec<u64> = round_players(&tool.ui.state)
            .iter()
            .map(|p| p["seat"].as_u64().expect("seat"))
            .collect();
        assert_eq!(players, vec![1, 2], "{}", tool.ui.state);
    }
    finish_all(tools).await;
    relay.shutdown().await;
}

/// B22: `create_room` takes `capacity`, the saved `capacity` is the default, and `arena_relay`
/// says what is known about the relay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b22_create_room_takes_the_capacity_and_arena_relay_is_reported() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());

    // An address the user typed: whether it has arena rooms is not known.
    let mut host = start_server(0).await;
    configure(&mut host.ui, "host", &url).await;
    host.ui.send(json!({"type": "create_room", "capacity": 4})).await;
    host.ui.wait_for("arena room", |s| s["room"]["code"].is_string()).await;
    assert_eq!(host.ui.state["room"]["arena"]["capacity"], 4, "{}", host.ui.state);
    assert_eq!(host.ui.state["arena_relay"], "unknown", "{}", host.ui.state);
    host.handle.shutdown().await;

    // The saved capacity is the default of `create_room` without `capacity`.
    let mut saved = start_server(0).await;
    configure(&mut saved.ui, "saved", &url).await;
    saved.ui.send(json!({"type": "set_config", "capacity": 3})).await;
    saved.ui.send(json!({"type": "create_room"})).await;
    saved.ui.wait_for("arena room of the saved size", |s| s["room"]["code"].is_string()).await;
    assert_eq!(saved.ui.state["room"]["arena"]["capacity"], 3, "{}", saved.ui.state);
    saved.handle.shutdown().await;

    // The embedded relay is used (no address typed, no public relay): arena rooms are possible.
    let mut embedded = start_server(0).await;
    embedded.ui.send(json!({"type": "set_config", "relay_url": "", "public_relay": false})).await;
    embedded.ui.wait_for("arena_relay yes", |s| s["arena_relay"] == "yes").await;
    embedded.handle.shutdown().await;

    // A relay that ignores `capacity`: the tool leaves it and says so.
    let old_addr = relay_without_capacity().await;
    let old_url = format!("ws://{old_addr}/room");
    let mut old = start_server(0).await;
    configure(&mut old.ui, "old", &old_url).await;
    old.ui.send(json!({"type": "create_room", "capacity": 4})).await;
    old.ui.wait_for("arena_unsupported", |s| s["relay_error"] == "arena_unsupported").await;
    assert_eq!(old.ui.state["room"], Value::Null, "{}", old.ui.state);
    old.handle.shutdown().await;

    relay.shutdown().await;
}

/// B21 (docs/battle-arena.md 13.2, 14.3, settled): the host may start now without being ready
/// itself, when two others are ready. The others may not, and the host watches the round.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b21_host_without_the_chart_can_start_now_and_others_cannot() {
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

    // Round 2: seat 2 picks; the host does not have the chart, seat 4 has it but is not ready
    // (so the round does not start by itself).
    wait_candidate(&mut tools[1]).await;
    propose(&mut tools[1]).await;
    tools[0].fake().answer_query(false).await;
    wait_phase(&mut tools, "confirm").await;
    tools[1].ui.send(json!({"type": "ready", "ready": true})).await;
    tools[2].ui.send(json!({"type": "ready", "ready": true})).await;
    tools[0]
        .ui
        .wait_for("host can start now", |s| {
            s["room"]["round"]["can_start_now"] == true && s["room"]["round"]["ready_count"] == 2
        })
        .await;
    assert_eq!(tools[1].ui.state["room"]["round"]["can_start_now"], false);
    assert_eq!(tools[2].ui.state["room"]["round"]["can_start_now"], false);
    assert_eq!(tools[3].ui.state["room"]["round"]["can_start_now"], false);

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

/// B24 (docs/battle-arena.md 14.6, settled): `round.players[].name` is the name at the start of
/// the round. A player that leaves mid-play keeps its name in `players` until the round ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b24_player_names_stay_until_the_round_ends_even_for_a_leaver() {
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
    wait_candidate(&mut tools[0]).await;
    propose(&mut tools[0]).await;
    wait_phase(&mut tools, "confirm").await;
    ready_all(&mut tools).await;
    wait_started(&mut tools[2]).await;

    // p3 plays part of its chart (EX 9) and then leaves.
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
        let players = &state["room"]["round"]["players"];
        assert_eq!(by_seat(players, 1)["name"], "p1", "{state}");
        assert_eq!(by_seat(players, 2)["name"], "p2", "{state}");
        let p3 = by_seat(players, 3);
        assert_eq!(p3["name"], "p3", "{state}");
        assert_eq!(p3["left"], true, "{state}");
        assert_eq!(p3["final"], true, "{state}");
    }
    finish_all(tools).await;
    relay.shutdown().await;
}

/// Round 1 of the B24 tests: seat 1 picks, seat 2 (a fake BMZ that answers its query) plays,
/// then the round is over and the next one can start.
async fn play_round_one_with_fake_seat_two(tools: &mut [Tool]) {
    wait_candidate(&mut tools[0]).await;
    propose(&mut tools[0]).await;
    tools[1].fake().answer_query(true).await;
    wait_phase(tools, "confirm").await;
    ready_all(tools).await;
    wait_started(&mut tools[1]).await;
    play_all(tools[1].fake(), 1, &[0, 0, 1, 0]).await;
    wait_phase(tools, "finished").await;
    next_round_all(tools).await;
    wait_phase(tools, "idle").await;
}

/// B24: a player that comes in after the go of its round has `scores_hidden` (and no players);
/// the same is false for a player that comes in before the go (Proposed, Confirm) and sees the
/// scores of the round.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b24_scores_hidden_only_for_a_join_after_the_go() {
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
    play_round_one_with_fake_seat_two(&mut tools).await;

    // Round 2: seat 2 picks; its query stays open, so the round is Proposed.
    wait_candidate(&mut tools[1]).await;
    propose(&mut tools[1]).await;
    wait_phase(&mut tools, "proposed").await;
    let mut before_go = Tool::simmed(&url, "p4").await;
    join_room(&mut before_go, &code).await;
    before_go
        .ui
        .wait_for_within(LONG, "joined while proposed", |s| {
            s["room"]["round"]["number"] == 2 && phase(s) == "proposed"
        })
        .await;
    assert_eq!(before_go.ui.state["room"]["round"]["scores_hidden"], false);

    // Confirm: still before the go, so still not hidden.
    tools[1].fake().answer_query(true).await;
    wait_phase(&mut tools, "confirm").await;
    // The joiner has no chart answer of its own, so it stays Proposed until the go; it is still
    // not hidden, because the go has not come yet.
    let _ = before_go.ui.observe(Duration::from_millis(300)).await;
    assert_eq!(before_go.ui.state["room"]["round"]["scores_hidden"], false);

    // The go: the joiner sees the scores of the round, so it is not hidden any more.
    ready_all(&mut tools).await;
    wait_started(&mut tools[1]).await;
    play_all(tools[1].fake(), 2, &[0, 1, 0]).await;
    wait_phase(&mut tools, "finished").await;
    before_go.ui.wait_for_within(LONG, "joiner finished", |s| phase(s) == "finished").await;
    {
        let state = &before_go.ui.state;
        assert_eq!(state["room"]["round"]["scores_hidden"], false, "{state}");
        let names: Vec<&str> =
            round_players(state).iter().map(|p| p["name"].as_str().expect("name")).collect();
        assert_eq!(names, vec!["p1", "p2", "p3"], "{state}");
    }
    before_go.finish().await;

    finish_all(tools).await;
    relay.shutdown().await;
}

/// B24: a player that comes in after the go (here: during Playing) has `scores_hidden` true and
/// no players; the players already in the round have it false.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b24_a_join_during_playing_has_scores_hidden_and_no_players() {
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
    play_round_one_with_fake_seat_two(&mut tools).await;

    // Round 2: seat 2 picks and plays by hand, so the round is Playing when the joiner comes in.
    wait_candidate(&mut tools[1]).await;
    propose(&mut tools[1]).await;
    tools[1].fake().answer_query(true).await;
    wait_phase(&mut tools, "confirm").await;
    ready_all(&mut tools).await;
    wait_started(&mut tools[1]).await;
    play_begin(tools[1].fake(), 2, &[0, 1, 0]).await;
    tools[0].ui.wait_for_within(LONG, "round 2 playing", |s| phase(s) == "playing").await;

    let mut late = Tool::simmed(&url, "p4").await;
    join_room(&mut late, &code).await;
    late.ui
        .wait_for_within(LONG, "joined during playing", |s| {
            s["room"]["round"]["number"] == 2 && phase(s) == "playing"
        })
        .await;
    {
        let state = &late.ui.state;
        assert_eq!(state["room"]["round"]["scores_hidden"], true, "{state}");
        assert_eq!(state["room"]["round"]["players"], json!([]), "{state}");
    }
    assert_eq!(tools[0].ui.state["room"]["round"]["scores_hidden"], false);

    // The round ends; the joiner still has no scores of it.
    play_end(tools[1].fake(), 2, &[0, 1, 0], 5).await;
    wait_phase(&mut tools, "finished").await;
    assert_eq!(late.ui.state["room"]["round"]["scores_hidden"], true, "{}", late.ui.state);
    assert_eq!(late.ui.state["room"]["round"]["players"], json!([]), "{}", late.ui.state);
    late.finish().await;
    finish_all(tools).await;
    relay.shutdown().await;
}
