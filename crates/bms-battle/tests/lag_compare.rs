//! S7 (docs/battle.md 21.3, 21.7): in an arena, `ex_at_my_note` is the own EX score minus the
//! difference at the position both players have reached; `rank`, `rival` and `diff` follow from
//! it. An opponent that is ahead, or one that is settled, is compared as before. Also the
//! arena's `judge_lag_ms` (21.4): the slowest opponent. Four tools with fake players, one relay.

mod common;

use bms_battle_proto::{LinkEvent, Tick};
use common::arena::*;
use common::{FakeBmz, start_relay};
use serde_json::Value;

fn tick(play_id: u64, time_us: i64) -> LinkEvent {
    LinkEvent::Tick(Tick {
        play_id,
        time_us,
        ex: 0,
        combo: 0,
        max_combo: 0,
        past_notes: 0,
        gauge: 80.0,
        keys: 0,
        gauge_type: None,
    })
}

fn player(state: &Value, seat: u64) -> &Value {
    by_seat(&state["room"]["round"]["players"], seat)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s7_arena_compares_at_the_position_both_have_reached() {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::scripted(&url, "p1", &[]).await,
        Tool::scripted(&url, "p2", &[]).await,
        Tool::scripted(&url, "p3", &[]).await,
        Tool::scripted(&url, "p4", &[]).await,
    ];
    let code = create_room(&mut tools[0], 4).await;
    for tool in tools.iter_mut().skip(1) {
        join_room(tool, &code).await;
    }
    wait_party(&mut tools, 4).await;
    wait_candidate(&mut tools[0]).await;
    propose(&mut tools[0]).await;
    wait_phase(&mut tools, "confirm").await;
    ready_all(&mut tools).await;
    for tool in tools.iter_mut() {
        wait_started(tool).await;
    }

    // Seat 1 (the tool looked at) has judged 4 notes: EX 8 (2 + 2 + 2 + 2).
    let me: &mut FakeBmz = tools[0].fake();
    play_begin(me, 1, &[0, 0, 0, 0]).await;
    me.send(&tick(1, 5_000_000)).await;
    // Seat 2 has judged 2 notes, two GREAT: EX 2. Its judgements have not all arrived, so it is
    // taken as equal to seat 1 for the rest: 8 - (4 - 2) = 6 (it was 2 before).
    play_begin(tools[1].fake(), 1, &[1, 1]).await;
    // Seat 3 is ahead: 6 notes, all PGREAT. At seat 1's 4th note it has EX 8, as before.
    play_begin(tools[2].fake(), 1, &[0, 0, 0, 0, 0, 0]).await;
    // Seat 4 judged 2 GOOD notes and is settled (its result is in): its EX at seat 1's 4th note
    // is 0, as before (the new rule would have given 4).
    play_all(tools[3].fake(), 1, &[2, 2]).await;

    let state = tools[0]
        .ui
        .wait_for_within(LONG, "all four judge tracks", |s| {
            let players = s["room"]["round"]["players"].as_array().map_or(0, Vec::len);
            players == 4
                && [(1, 4), (2, 2), (3, 6), (4, 2)]
                    .iter()
                    .all(|&(seat, n)| player(s, seat)["past_notes"] == n)
                && player(s, 4)["final"] == true
        })
        .await;

    let value = |seat: u64| player(&state, seat)["ex_at_my_note"].as_u64().expect("ex_at_my_note");
    assert_eq!(value(1), 8, "{state}");
    assert_eq!(value(2), 6, "behind: the difference at its position (2 notes) is applied");
    assert_eq!(value(3), 8, "ahead: its EX at my 4th note");
    assert_eq!(value(4), 0, "settled: its EX at my 4th note, as before");
    // The EX shown under the bar is the real one.
    assert_eq!(player(&state, 2)["ex"], 2);
    assert_eq!(player(&state, 3)["ex"], 12);
    // Rank, rival and diff come from the values: 8, 6, 8, 0 -> 1, 3, 1, 4. Seat 1 is tied for
    // first; its rival is the best other, seat 3, and the difference is 0.
    let rank = |seat: u64| player(&state, seat)["rank"].as_u64().expect("rank");
    assert_eq!((rank(1), rank(2), rank(3), rank(4)), (1, 3, 1, 4), "{state}");
    assert_eq!(state["room"]["round"]["rival"], 3, "{state}");
    assert_eq!(state["room"]["round"]["diff"], 0, "{state}");

    // 21.4: the others' judgements (chart times 1.0 s to 2.25 s) arrived while the own chart time
    // was about 5 s: the delay is about 3 to 4 s; the slowest opponent is shown.
    let lag = &state["room"]["round"]["judge_lag_ms"];
    let median = lag["median"].as_i64().expect("judge_lag_ms.median");
    let max = lag["max"].as_i64().expect("judge_lag_ms.max");
    assert!((2_500..=6_000).contains(&median), "median {median}: {state}");
    assert!(max >= median && max <= 6_000, "max {max}: {state}");
    finish_all(tools).await;
    relay.shutdown().await;
}
