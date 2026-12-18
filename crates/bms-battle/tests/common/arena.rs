//! Helpers of the arena tests (docs/battle-arena.md 18, B7 to B22). A tool is an `App`-like
//! instance: either a simulated player (`sim`, plays by itself) or a `FakeBmz` the test drives
//! step by step. Every wait has a timeout.

use super::{App, FakeBmz, Server, Ui, configure, phase, play_start, start_server};
use bms_battle::ServerHandle;
use bms_battle::sim::{self, SimOptions, SimStats};
use bms_battle_proto::{ChartInfo, JudgeEvent, LinkEvent, PlayResult};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// Waits for a whole round (a simulated play takes about 2.5 s).
pub const LONG: Duration = Duration::from_secs(40);
/// `go_delay_ms` of every arena tool: the countdown after `go`.
const GO_DELAY_MS: u32 = 300;

/// The chart every tool of the arena tests selects: the first chart of the simulator, so that a
/// simulated player and a fake BMZ play the same chart.
pub fn arena_chart() -> ChartInfo {
    sim::charts()[0].clone()
}

/// One tool of an arena room: its UI client, its BMZ (a fake one, or none for a simulated
/// player that runs in a task) and its server.
pub struct Tool {
    pub name: String,
    pub ui: Ui,
    pub bmz: Option<FakeBmz>,
    pub server: ServerHandle,
    /// The counters of a simulated player (`None` for a fake BMZ).
    pub stats: Option<Arc<SimStats>>,
    /// The task of a simulated player; public so that a test can build a `Tool` with its own
    /// options.
    pub sim_task: Option<tokio::task::JoinHandle<()>>,
}

impl Tool {
    /// A tool whose BMZ is a `FakeBmz`. `caps` are the capabilities its `hello` announces; it
    /// selects `arena_chart()`.
    pub async fn scripted(relay_url: &str, name: &str, caps: &[&str]) -> Tool {
        let App { server, mut ui, mut bmz } = App::start(GO_DELAY_MS).await;
        configure(&mut ui, name, relay_url).await;
        // With `engine` a BMZ announces exactly `caps`; without it the tool implies the old
        // capabilities (session.rs `OwnPlayer::from_hello`).
        bmz.engine = Some("bmz".to_string());
        bmz.set_caps(caps);
        bmz.open_select(Some(arena_chart())).await;
        Tool { name: name.to_string(), ui, bmz: Some(bmz), server, stats: None, sim_task: None }
    }

    /// A tool whose BMZ is a simulated player with the default capabilities.
    pub async fn simmed(relay_url: &str, name: &str) -> Tool {
        Tool::simmed_with(relay_url, name, |_| {}).await
    }

    /// A simulated player; `tweak` changes its options before it starts (for example its caps).
    pub async fn simmed_with(
        relay_url: &str,
        name: &str,
        tweak: impl FnOnce(&mut SimOptions),
    ) -> Tool {
        let Server { handle, mut ui } = start_server(GO_DELAY_MS).await;
        configure(&mut ui, name, relay_url).await;
        let mut opts = SimOptions::new(handle.addr().port());
        opts.name = name.to_string();
        opts.song_duration = Duration::from_millis(2500);
        opts.start_delay = Duration::from_millis(100);
        tweak(&mut opts);
        let stats = Arc::new(SimStats::default());
        let task_stats = stats.clone();
        let task = tokio::spawn(async move {
            let _ = sim::run_with_stats(opts, task_stats).await;
        });
        Tool {
            name: name.to_string(),
            ui,
            bmz: None,
            server: handle,
            stats: Some(stats),
            sim_task: Some(task),
        }
    }

    /// Stops the simulated player (if any) and the server.
    pub async fn finish(self) {
        let Tool { ui, bmz, server, sim_task, .. } = self;
        if let Some(task) = sim_task {
            task.abort();
        }
        drop(ui);
        drop(bmz);
        server.shutdown().await;
    }

    /// The fake BMZ of this tool (panics for a simulated player).
    pub fn fake(&mut self) -> &mut FakeBmz {
        self.bmz.as_mut().expect("this tool has a fake BMZ")
    }
}

/// Stops every tool.
pub async fn finish_all(tools: Vec<Tool>) {
    for tool in tools {
        tool.finish().await;
    }
}

// ----- room --------------------------------------------------------------------------------------

/// The first tool makes a room of `capacity`; returns its code once the room shows it.
pub async fn create_room(host: &mut Tool, capacity: u8) -> String {
    host.ui.send(json!({"type": "create_room", "capacity": capacity})).await;
    let state = host.ui.wait_for("room code", |s| s["room"]["code"].is_string()).await;
    state["room"]["code"].as_str().expect("room code").to_string()
}

/// Joins the room and waits until the tool has its seat. The relay gives seats in the order it
/// takes the joins, so callers join one by one to get the seats in the order of the calls.
pub async fn join_room(tool: &mut Tool, code: &str) {
    tool.ui.send(json!({"type": "join_room", "code": code})).await;
    let what = format!("{} joined the room", tool.name);
    tool.ui.wait_for(&what, |s| s["room"]["arena"]["me"].is_u64()).await;
}

/// Waits until every tool sees `members` people in its room, each of them connected.
pub async fn wait_party(tools: &mut [Tool], members: usize) {
    for tool in tools.iter_mut() {
        let what = format!("{}: {members} connected members", tool.name);
        tool.ui
            .wait_for_within(LONG, &what, move |s| {
                s["room"]["members"].as_array().is_some_and(|list| {
                    list.len() == members && list.iter().all(|m| m["link"] == true)
                })
            })
            .await;
    }
}

/// Waits until the picker has a chart of its own to propose.
pub async fn wait_candidate(picker: &mut Tool) {
    picker
        .ui
        .wait_for_within(LONG, "candidate", |s| s["room"]["candidate"]["sha256"].is_string())
        .await;
}

/// The seat of the tool, from its own state.
pub fn my_seat(state: &Value) -> u64 {
    state["room"]["arena"]["me"].as_u64().expect("arena.me")
}

/// The item of a list of `{ "seat": n, ... }` objects with `seat`.
pub fn by_seat(list: &Value, seat: u64) -> &Value {
    list.as_array()
        .expect("list")
        .iter()
        .find(|item| item["seat"] == seat)
        .unwrap_or_else(|| panic!("no entry of seat {seat} in {list}"))
}

/// Sets the round settings of the room (host, between rounds).
pub async fn set_settings(host: &mut Tool, pick: &str, rounds: u32) {
    host.ui.send(json!({"type": "set_settings", "pick": pick, "rounds": rounds})).await;
}

// ----- round -------------------------------------------------------------------------------------

/// Waits until every tool shows the phase `want` (`proposed`, `confirm`, `countdown`, `playing`,
/// `finished`, `idle`).
pub async fn wait_phase(tools: &mut [Tool], want: &'static str) {
    for tool in tools.iter_mut() {
        let what = format!("{}: phase {want}", tool.name);
        tool.ui.wait_for_within(LONG, &what, move |s| phase(s) == want).await;
    }
}

/// Waits until the tool is in the countdown or already playing.
pub async fn wait_started(tool: &mut Tool) {
    let what = format!("{}: countdown or playing", tool.name);
    tool.ui.wait_for_within(LONG, &what, |s| matches!(phase(s), "countdown" | "playing")).await;
}

pub async fn propose(picker: &mut Tool) {
    picker.ui.send(json!({"type": "propose"})).await;
}

pub async fn ready_all(tools: &mut [Tool]) {
    for tool in tools.iter_mut() {
        tool.ui.send(json!({"type": "ready", "ready": true})).await;
    }
}

pub async fn next_round_all(tools: &mut [Tool]) {
    for tool in tools.iter_mut() {
        tool.ui.send(json!({"type": "next_round"})).await;
    }
}

/// The players of the round as the state lists them.
pub fn round_players(state: &Value) -> Vec<&Value> {
    state["room"]["round"]["players"].as_array().expect("players").iter().collect()
}

// ----- scripted plays of a fake BMZ -----------------------------------------------------------------

/// EX score of judge codes (0 PGREAT = 2, 1 GREAT = 1, the rest 0), as the 1v1 helpers count it.
pub fn ex_of_codes(codes: &[u8]) -> u32 {
    codes
        .iter()
        .map(|&code| match code {
            0 => 2,
            1 => 1,
            _ => 0,
        })
        .sum()
}

/// `play_start` of `arena_chart()` and the judges of `codes`. The play is not ended.
pub async fn play_begin(bmz: &mut FakeBmz, play_id: u64, codes: &[u8]) {
    let mut start = play_start(play_id, codes.len() as u32);
    start.chart = arena_chart();
    bmz.send(&LinkEvent::PlayStart(start)).await;
    let events: Vec<JudgeEvent> = codes
        .iter()
        .enumerate()
        .map(|(i, &code)| JudgeEvent {
            seq: i as u64 + 1,
            time_us: 1_000_000 + i as i64 * 250_000,
            lane: (i % 7 + 1) as u8,
            judge: code,
            side: 0,
            delta_us: 0,
            advances: true,
            note_id: Some(i as u32),
        })
        .collect();
    bmz.send(&LinkEvent::Judges { play_id, events }).await;
}

/// Ends a play begun with `play_begin`: `play_end` (finished), `result` and `scene: result`.
pub async fn play_end(bmz: &mut FakeBmz, play_id: u64, codes: &[u8], clear: u8) {
    bmz.send(&LinkEvent::PlayEnd { play_id, reason: "finished".to_string() }).await;
    let mut counts = [0_u32; 6];
    for &code in codes {
        counts[usize::from(code)] += 1;
    }
    let bp = counts[3] + counts[4];
    bmz.send(&LinkEvent::Result(PlayResult {
        play_id,
        ex: ex_of_codes(codes),
        max_combo: codes.len() as u32,
        bp,
        counts,
        clear,
        gauge: 60.0,
        score_rate: 50.0,
    }))
    .await;
    bmz.send(&LinkEvent::Scene { scene: "result".to_string() }).await;
}

/// A whole play of a fake BMZ that needs no `start_chart` (the tool starts it by itself).
pub async fn play_all(bmz: &mut FakeBmz, play_id: u64, codes: &[u8]) -> u32 {
    play_begin(bmz, play_id, codes).await;
    play_end(bmz, play_id, codes, 5).await;
    ex_of_codes(codes)
}

// ----- the expected ranks ----------------------------------------------------------------------------

/// The competition rank of every `(seat, ex)`: 1 + the number of values larger than it.
pub fn expected_ranks(values: &[(u64, u64)]) -> Vec<(u64, u64)> {
    values
        .iter()
        .map(|&(seat, ex)| {
            let better = values.iter().filter(|&&(_, other)| other > ex).count() as u64;
            (seat, better + 1)
        })
        .collect()
}
