//! T8 (arena) and T9 of docs/battle.md 23.8: simulated players of the two engines play one
//! round in a room whose arrangement is S-RANDOM. They lay their notes out by the battle
//! S-RANDOM of the `lr2_seed` of the `arm` (`sim::build_battle_srandom_layout`), so the
//! `lane_hash` matches and the screen says "同じ配置". A 2P side mirrors one of them.
//! Uses the helpers of `cross_player_e2e.rs` and `side_mirror_e2e.rs`.

mod common;

use bms_battle::sim::{
    self, SimOptions, SimStats, build_battle_srandom_layout, build_layout, mirror_keys,
};
use bms_battle_proto::{LayoutNote, cap, lane_hash, layout_hash};
use common::arena::{self, Tool};
use common::*;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// Long enough for a 1.5 s synthetic song plus the countdown on a busy machine.
const LONG: Duration = Duration::from_secs(30);
const SONG: Duration = Duration::from_millis(1500);
/// Length of the song of `Tool::simmed` (tests/common/arena.rs).
const ARENA_SONG: Duration = Duration::from_millis(2500);

fn sim_options(port: u16, name: &str, engine: &str, side: &str) -> SimOptions {
    let mut opts = SimOptions::new(port);
    opts.name = name.to_string();
    opts.song_duration = SONG;
    opts.start_delay = Duration::from_millis(100);
    opts.engine = engine.to_string();
    opts.side = Some(side.to_string());
    opts
}

struct Pair {
    host: Value,
    guest: Value,
    host_stats: Arc<SimStats>,
    guest_stats: Arc<SimStats>,
}

/// One round of a 1v1 room of an `engine` sim on `host_side` against an `engine` sim on
/// `guest_side`; the room's arrangement is `arrange`.
async fn play_pair(
    host_engine: &str,
    host_side: &str,
    guest_engine: &str,
    guest_side: &str,
    arrange: &str,
) -> Pair {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = start_server(200).await;
    let mut guest = start_server(200).await;
    let host_stats = Arc::new(SimStats::default());
    let guest_stats = Arc::new(SimStats::default());
    let host_task = tokio::spawn(sim::run_with_stats(
        sim_options(host.handle.addr().port(), "sim-host", host_engine, host_side),
        host_stats.clone(),
    ));
    let guest_task = tokio::spawn(sim::run_with_stats(
        sim_options(guest.handle.addr().port(), "sim-guest", guest_engine, guest_side),
        guest_stats.clone(),
    ));

    form_room(&mut host.ui, &mut guest.ui, &relay_url).await;
    host.ui
        .send(json!({"type": "set_settings", "arrange": arrange, "pick": "alternate", "rounds": 1}))
        .await;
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

    host_task.abort();
    guest_task.abort();
    drop(host.ui);
    drop(guest.ui);
    host.handle.shutdown().await;
    guest.handle.shutdown().await;
    relay.shutdown().await;
    Pair { host: host_state, guest: guest_state, host_stats, guest_stats }
}

/// The unarranged-then-S-RANDOM layout of the chart the sims select, for `lr2_seed`.
fn expected_layout(lr2_seed: u32) -> (usize, Vec<LayoutNote>) {
    (0, build_battle_srandom_layout(lr2_seed, 0, SONG))
}

fn lr2_seed_of(stats: &SimStats) -> u32 {
    stats.last_arm_lr2.lock().expect("lock").expect("the sim was armed with an LR2 seed")
}

/// The round both tools show: `same_layout` and whether one side was mirrored.
fn assert_same(pair: &Pair, mirrored: bool) {
    for (name, state) in [("host", &pair.host), ("guest", &pair.guest)] {
        let round: &Value = &state["room"]["round"];
        assert_eq!(round["same_layout"], true, "{name}: {state}");
        assert_eq!(round["same_layout_mirrored"], mirrored, "{name}: {state}");
        assert_eq!(state["room"]["lr2_srandom_room"], true, "{name}: {state}");
    }
}

fn mirrored(notes: &[LayoutNote]) -> Vec<LayoutNote> {
    let mut copy = notes.to_vec();
    mirror_keys(&mut copy);
    copy
}

#[tokio::test]
async fn t9_a_bmz_sim_and_an_lr2_sim_have_the_same_lane_hash_in_an_s_random_room() {
    let pair = play_pair("bmz", "1p", "lr2", "1p", "s-random").await;
    assert_same(&pair, false);
    let lr2_seed = lr2_seed_of(&pair.host_stats);
    assert_eq!(lr2_seed, lr2_seed_of(&pair.guest_stats), "one LR2 seed for both");
    for stats in [&pair.host_stats, &pair.guest_stats] {
        assert_eq!(
            stats.last_arm_arrange.lock().expect("lock").as_deref(),
            Some("s-random"),
            "the arm names the room's arrangement"
        );
    }
    let (_, expected) = expected_layout(lr2_seed);
    assert_eq!(pair.host_stats.layout_hashes()[0], layout_hash(&expected));
    assert_eq!(pair.guest_stats.layout_hashes()[0], layout_hash(&expected));
    // Not the plain synthetic layout of the seed: the battle S-RANDOM was applied.
    assert_ne!(
        layout_hash(&expected),
        layout_hash(&build_layout(u64::from(lr2_seed), 0, SONG)),
        "the S-RANDOM layout differs from the seeded synthetic layout"
    );
    assert_eq!(lane_hash(&expected).len(), 64);
}

#[tokio::test]
async fn t9_a_2p_bmz_sim_is_the_mirror_of_the_1p_lr2_sim() {
    let pair = play_pair("bmz", "2p", "lr2", "1p", "s-random").await;
    assert_same(&pair, true);
    let lr2_seed = lr2_seed_of(&pair.host_stats);
    let (_, expected) = expected_layout(lr2_seed);
    assert_eq!(pair.host_stats.layout_hashes()[0], layout_hash(&mirrored(&expected)), "2P BMZ");
    assert_eq!(pair.guest_stats.layout_hashes()[0], layout_hash(&expected), "1P OpenLR2");
    // The 2P side of the room is the host: its arm said mirror, the guest's did not.
    let host_arm = pair.host_stats.last_arm_layout.lock().expect("lock").clone().expect("arm");
    let guest_arm = pair.guest_stats.last_arm_layout.lock().expect("lock").clone().expect("arm");
    assert!(host_arm.0 && !guest_arm.0, "{host_arm:?} {guest_arm:?}");
    assert_eq!(guest_arm.1.map(|o| (o.arrange, o.mirror)), Some(("s-random".to_string(), true)));
}

#[tokio::test]
async fn t9_a_2p_lr2_sim_with_arm_mirror_is_the_mirror_of_the_1p_bmz_sim() {
    let pair = play_pair("bmz", "1p", "lr2", "2p", "s-random").await;
    assert_same(&pair, true);
    let lr2_seed = lr2_seed_of(&pair.host_stats);
    let (_, expected) = expected_layout(lr2_seed);
    assert_eq!(pair.host_stats.layout_hashes()[0], layout_hash(&expected), "1P BMZ");
    assert_eq!(
        pair.guest_stats.layout_hashes()[0],
        layout_hash(&mirrored(&expected)),
        "2P OpenLR2"
    );
    let guest_arm = pair.guest_stats.last_arm_layout.lock().expect("lock").clone().expect("arm");
    assert!(guest_arm.0, "the OpenLR2 sim is told to mirror: {guest_arm:?}");
}

#[tokio::test]
async fn t9_random_of_a_2p_lr2_sim_is_mirrored_too() {
    // RANDOM (stage 2): the same mirror for an OpenLR2 on the 2P side.
    let pair = play_pair("bmz", "1p", "lr2", "2p", "random").await;
    for (name, state) in [("host", &pair.host), ("guest", &pair.guest)] {
        let round: &Value = &state["room"]["round"];
        assert_eq!(round["same_layout"], true, "{name}: {state}");
        assert_eq!(round["same_layout_mirrored"], true, "{name}: {state}");
        // The room flag does not depend on the arrangement that is set.
        assert_eq!(state["room"]["lr2_srandom_room"], true, "{name}: {state}");
    }
    let lr2_seed = lr2_seed_of(&pair.host_stats);
    let plain = build_layout(u64::from(lr2_seed), 0, SONG);
    assert_eq!(pair.host_stats.layout_hashes()[0], layout_hash(&plain), "1P BMZ");
    assert_eq!(pair.guest_stats.layout_hashes()[0], layout_hash(&mirrored(&plain)), "2P OpenLR2");
}

// ---------------------------------------------------------------------------------------------
// T8 (arena): the room of the battle S-RANDOM.
// ---------------------------------------------------------------------------------------------

/// One round of an arena of three sims (BMZ, an lr2, BMZ) in a room of S-RANDOM. `third_caps`
/// are the capabilities of the third sim (`None`: all).
async fn arena_round(
    third_caps: Option<Vec<String>>,
) -> (bms_battle::ServerHandle, Vec<Tool>, Vec<Value>) {
    let relay = start_relay().await;
    let url = format!("ws://{}/room", relay.addr());
    let mut tools = vec![
        Tool::simmed(&url, "p1").await,
        Tool::simmed_with(&url, "p2", |o| o.engine = "lr2".to_string()).await,
        Tool::simmed_with(&url, "p3", move |o| o.caps = third_caps).await,
    ];
    let code = arena::create_room(&mut tools[0], 3).await;
    for tool in tools.iter_mut().skip(1) {
        arena::join_room(tool, &code).await;
    }
    arena::wait_party(&mut tools, 3).await;
    tools[0]
        .ui
        .send(json!({"type": "set_settings", "arrange": "s-random", "pick": "rotate", "rounds": 1}))
        .await;
    arena::wait_candidate(&mut tools[0]).await;
    arena::propose(&mut tools[0]).await;
    arena::wait_phase(&mut tools, "confirm").await;
    arena::ready_all(&mut tools).await;
    arena::wait_phase(&mut tools, "finished").await;
    let states = tools.iter().map(|tool| tool.ui.state.clone()).collect();
    (relay, tools, states)
}

fn arm_of(tool: &Tool) -> (u32, Option<String>) {
    let stats = tool.stats.as_ref().expect("a sim");
    (lr2_seed_of(stats), stats.last_arm_arrange.lock().expect("lock").clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t8_an_arena_of_players_with_arm_lr2_srandom_gets_the_arm_and_the_same_layout() {
    let (relay, tools, states) = arena_round(None).await;
    for state in &states {
        assert_eq!(state["room"]["lr2_seed_room"], true, "{state}");
        assert_eq!(state["room"]["lr2_srandom_room"], true, "{state}");
    }
    let (seed, arrange) = arm_of(&tools[0]);
    for tool in &tools {
        assert_eq!(arm_of(tool), (seed, arrange.clone()), "{}: one arm for everybody", tool.name);
    }
    assert_eq!(arrange.as_deref(), Some("s-random"));
    let hashes: Vec<String> = tools
        .iter()
        .map(|tool| tool.stats.as_ref().expect("sim").layout_hashes()[0].clone())
        .collect();
    assert!(hashes.iter().all(|hash| *hash == hashes[0]), "layouts: {hashes:?}");
    // The simulated players of the arena tests play a 2.5 s song.
    let expected = build_battle_srandom_layout(seed, 0, ARENA_SONG);
    assert_eq!(hashes[0], layout_hash(&expected));
    arena::finish_all(tools).await;
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t8_an_arena_with_one_player_without_arm_lr2_srandom_is_not_an_srandom_room() {
    let without: Vec<String> = SimOptions::new(0)
        .advertised_caps()
        .into_iter()
        .filter(|name| name != cap::ARM_LR2_SRANDOM)
        .collect();
    let (relay, tools, states) = arena_round(Some(without)).await;
    for state in &states {
        assert_eq!(state["room"]["lr2_seed_room"], true, "{state}");
        assert_eq!(state["room"]["lr2_srandom_room"], false, "{state}");
    }
    // The arm is the same as before: it names S-RANDOM and carries the LR2 seed, but the
    // layouts are not aligned (the third sim does not lay out the battle S-RANDOM).
    for tool in &tools {
        assert_eq!(arm_of(tool).1.as_deref(), Some("s-random"), "{}", tool.name);
    }
    let hashes: Vec<String> = tools
        .iter()
        .map(|tool| tool.stats.as_ref().expect("sim").layout_hashes()[0].clone())
        .collect();
    assert_eq!(hashes[0], hashes[1], "the two players that can are aligned");
    assert_ne!(hashes[0], hashes[2], "the third is not: {hashes:?}");
    arena::finish_all(tools).await;
    relay.shutdown().await;
}
