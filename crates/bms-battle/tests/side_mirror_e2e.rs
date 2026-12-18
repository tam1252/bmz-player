//! M10 (bms-battle, side mirror, docs/battle.md 17.7): two simulated BMZ players, one of them on
//! the 2P side (`--side 2p`), in a room whose arrangement is RANDOM. One round runs to the end.
//! The 2P play's lanes are the mirror of the 1P play's lanes, and `same_layout` is true on both
//! sides with `same_layout_mirrored` set. Uses the same helpers as `cross_player_e2e.rs`.

mod common;

use bms_battle::sim::{self, SimOptions, SimStats, build_layout, charts, mirror_keys};
use bms_battle_proto::layout_hash;
use common::*;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// Long enough for a 1.5 s synthetic song plus the countdown on a busy machine.
const LONG: Duration = Duration::from_secs(30);

fn sim_options(port: u16, name: &str, side: &str) -> SimOptions {
    let mut opts = SimOptions::new(port);
    opts.name = name.to_string();
    opts.song_duration = Duration::from_millis(1500);
    opts.start_delay = Duration::from_millis(100);
    opts.side = Some(side.to_string());
    // The room's arrangement is RANDOM; the sim also says so as its own option.
    opts.arrange = Some("random".to_string());
    opts
}

#[tokio::test]
async fn side_mirror_m10_a_2p_sim_plays_the_mirror_of_the_1p_sim_and_the_layouts_match() {
    let relay = start_relay().await;
    let relay_url = format!("ws://{}/room", relay.addr());
    let mut host = start_server(200).await;
    let mut guest = start_server(200).await;

    let one_p_stats = Arc::new(SimStats::default());
    let two_p_stats = Arc::new(SimStats::default());
    let one_p = tokio::spawn(sim::run_with_stats(
        sim_options(host.handle.addr().port(), "sim-1p", "1p"),
        one_p_stats.clone(),
    ));
    let two_p = tokio::spawn(sim::run_with_stats(
        sim_options(guest.handle.addr().port(), "sim-2p", "2p"),
        two_p_stats.clone(),
    ));

    form_room(&mut host.ui, &mut guest.ui, &relay_url).await;

    // The room's arrangement: RANDOM.
    host.ui
        .send(
            json!({"type": "set_settings", "arrange": "random", "pick": "alternate", "rounds": 1}),
        )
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

    // The 1P side is not mirrored, the 2P side is; the arms say so.
    let (seed, _) = one_p_stats.last_arm.lock().expect("lock").expect("1p sim armed");
    let one_p_arm = one_p_stats.last_arm_layout.lock().expect("lock").clone().expect("1p arm");
    let two_p_arm = two_p_stats.last_arm_layout.lock().expect("lock").clone().expect("2p arm");
    assert!(!one_p_arm.0, "the 1P sim is not mirrored: {one_p_arm:?}");
    assert!(two_p_arm.0, "the 2P sim is mirrored: {two_p_arm:?}");
    assert_eq!(
        one_p_arm.1.as_ref().map(|o| (o.arrange.as_str(), o.mirror)),
        Some(("random", true)),
        "the 1P sim knows the 2P side's arrangement and mirror"
    );
    assert_eq!(
        two_p_arm.1.as_ref().map(|o| (o.arrange.as_str(), o.mirror)),
        Some(("random", false)),
        "the 2P sim knows the 1P side's arrangement and mirror"
    );

    // The lanes: the 2P play is the 1P play with its keys reflected (same seed, same chart).
    let one_p_hash = one_p_stats.layout_hashes().into_iter().next().expect("1p play started");
    let two_p_hash = two_p_stats.layout_hashes().into_iter().next().expect("2p play started");
    let duration = Duration::from_millis(1500);
    let chart_index = (0..charts().len())
        .find(|&index| layout_hash(&build_layout(seed, index, duration)) == one_p_hash)
        .expect("the 1P play is one of the synthetic layouts");
    let base = build_layout(seed, chart_index, duration);
    assert_eq!(
        two_p_hash,
        layout_hash(&{
            let mut mirrored = base.clone();
            mirror_keys(&mut mirrored);
            mirrored
        }),
        "2P lanes are the 1P lanes reflected over the keys"
    );
    assert_ne!(one_p_hash, two_p_hash, "the mirror changes the layout");

    // Both sides agree that the layouts match once one side is mirrored.
    for (name, state) in [("host", &host_state), ("guest", &guest_state)] {
        let round: &Value = &state["room"]["round"];
        assert_eq!(round["same_layout"], true, "{name} sees the same layout: {state}");
        assert_eq!(round["same_layout_mirrored"], true, "{name} compared mirrored lanes: {state}");
    }

    one_p.abort();
    two_p.abort();
    drop(host.ui);
    drop(guest.ui);
    host.handle.shutdown().await;
    guest.handle.shutdown().await;
    relay.shutdown().await;
}
