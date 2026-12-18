//! Development-only simulated BMZ player (docs/battle.md 6.5).
//!
//! Connects to `/link` like BMZ does and plays a synthetic chart (7 keys + scratch, about 600
//! notes). The layout depends only on the armed seed, so equal seeds give equal `layout_hash`es.
//! With an `lr2_seed` and `arrange: "s-random"` the layout is the synthetic sample chart laid
//! out by the battle S-RANDOM (docs/battle.md 23.3), whatever the engine.

use anyhow::Context;
use bms_battle_proto::battle_srandom::{SrItem, SrKind, battle_srandom};
use bms_battle_proto::lr2_random::Lr2Mt19937;
use bms_battle_proto::{
    ArmOpponent, ChartInfo, JudgeEvent, LayoutNote, LinkCommand, LinkEvent, PROTOCOL, PlayResult,
    PlayStart, Tick, cap, lane_hash, layout_hash,
};
use futures_util::{SinkExt, StreamExt};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

const NOTE_COUNT: usize = 600;
const LANE_COUNT: u8 = 8;
const LN_EVERY: usize = 100;
const TICK_INTERVAL: Duration = Duration::from_millis(33);
/// With `--follow` the loop also runs when a `state` arrives; a `tick` is sent only after this long.
const TICK_MIN_GAP: Duration = Duration::from_millis(30);

/// Options of a simulated player.
#[derive(Debug, Clone)]
pub struct SimOptions {
    /// Port of the local server (`/link`).
    pub port: u16,
    pub name: String,
    /// Probability-shaping skill, 0.0 (bad) to 1.0 (all PGREAT).
    pub skill: f32,
    /// Length of the synthetic song in real time (CLI default 60 s; tests use a few seconds).
    /// The note timing scales with it.
    pub song_duration: Duration,
    /// Time from `start_chart` to `play_start` (spec: 1.5 s).
    pub start_delay: Duration,
    /// Which of the three fixed charts `select` reports.
    pub chart_index: usize,
    /// Advertise `"start_hold"` and honour `start_chart { hold: true }` (docs/battle.md 14).
    pub start_hold: bool,
    /// `engine` of the `hello` (`"bmz"` / `"lr2"`; docs/battle.md 16.3). `"lr2"` numbers the
    /// notes differently from BMZ.
    pub engine: String,
    /// Capabilities to advertise; `None` is all of them, `arena` included (`start_hold`
    /// following `start_hold`). An empty list simulates a player that only sends the required
    /// messages; a list without `arena` simulates a BMZ that does not know the arena.
    pub caps: Option<Vec<String>>,
    /// Without `start_chart`: time from start-up (and from the end of a play) to the play the
    /// player starts by itself.
    pub start_after: Duration,
    /// Side to put the tool on (`"1p"` / `"2p"`): sent once per connection as `set_config` over
    /// the tool's `/ui` (docs/battle.md 17.2). A real BMZ has no such setting.
    pub side: Option<String>,
    /// Arrangement option the simulated profile has selected: sent as `options`, and the
    /// `arrange` of a play when `arm` names none (docs/battle.md 17.3).
    pub arrange: Option<String>,
    /// Judge in step with the first other player of the room, read from the tool's `/ui`
    /// (docs/battle.md 6.5, `--follow`).
    pub follow: bool,
}

impl SimOptions {
    /// The capabilities in the `hello`.
    pub fn advertised_caps(&self) -> Vec<String> {
        match &self.caps {
            Some(caps) => caps.clone(),
            None => [
                cap::QUERY_CHART,
                cap::START_CHART,
                cap::START_HOLD,
                cap::ARM_SEED,
                cap::OPPONENT,
                cap::OPTIONS,
                cap::ARM_MIRROR,
                cap::ARM_LR2,
                cap::ARM_LR2_SRANDOM,
                cap::ARENA,
            ]
            .into_iter()
            .filter(|name| *name != cap::START_HOLD || self.start_hold)
            // OpenLR2-Battle fixes the layout by an LR2 seed only (docs/battle.md 20.2) and does
            // not tell its arrangement option (`options`; docs/battle.md 23.2).
            .filter(|name| *name != cap::ARM_SEED || self.engine != "lr2")
            .filter(|name| *name != cap::OPTIONS || self.engine != "lr2")
            .map(str::to_string)
            .collect(),
        }
    }

    pub fn new(port: u16) -> Self {
        Self {
            port,
            name: "sim".to_string(),
            skill: 0.8,
            song_duration: Duration::from_secs(60),
            start_delay: Duration::from_millis(1500),
            chart_index: 0,
            start_hold: true,
            engine: "bmz".to_string(),
            caps: None,
            start_after: Duration::from_millis(8000),
            side: None,
            arrange: None,
            follow: false,
        }
    }
}

/// Counters a test can read while the sim runs.
#[derive(Debug, Default)]
pub struct SimStats {
    pub connections: AtomicU32,
    pub start_charts: AtomicU32,
    pub plays_started: AtomicU32,
    pub plays_finished: AtomicU32,
    pub opponent_begins: AtomicU32,
    pub opponent_ends: AtomicU32,
    /// Number of codes received through `opponent_judges`.
    pub opponent_codes: AtomicU64,
    /// Number of judge events received through `opponent_events`.
    pub opponent_events: AtomicU64,
    /// Number of `opponent_gauge` samples received.
    pub opponent_gauges: AtomicU64,
    /// Number of `opponent_result` received.
    pub opponent_results: AtomicU32,
    /// Arena messages (docs/battle-arena.md 6): `arena_begin`, the codes of `opponent_judges`
    /// and the `opponent_result` that carried a `seat`, `arena_player_left`,
    /// `arena_player_restart` and `arena_end`.
    pub arena_begins: AtomicU32,
    pub arena_codes: AtomicU64,
    pub arena_results: AtomicU32,
    pub arena_lefts: AtomicU32,
    pub arena_restarts: AtomicU32,
    pub arena_ends: AtomicU32,
    /// The `players` seats of the latest `arena_begin`.
    pub arena_players: Mutex<Vec<u8>>,
    /// `(seed, bms_random_seed)` of the latest `arm`.
    pub last_arm: Mutex<Option<(u64, u64)>>,
    /// `lr2_seed` of the latest `arm` (docs/battle.md 20.2); `None` when it carried none.
    pub last_arm_lr2: Mutex<Option<u32>>,
    /// `arrange` of the latest `arm` (`None` when it named none).
    pub last_arm_arrange: Mutex<Option<String>>,
    /// `lr2_seed` of every started play, in order.
    pub lr2_seeds: Mutex<Vec<Option<u32>>>,
    /// `(mirror, opponent)` of the latest `arm` (docs/battle.md 17.5).
    pub last_arm_layout: Mutex<Option<(bool, Option<ArmOpponent>)>>,
    /// `layout_hash` of every started play, in order.
    pub layout_hashes: Mutex<Vec<String>>,
}

impl SimStats {
    pub fn layout_hashes(&self) -> Vec<String> {
        self.layout_hashes.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// The three fixed synthetic charts.
pub fn charts() -> [ChartInfo; 3] {
    std::array::from_fn(|i| ChartInfo {
        sha256: chart_sha(i),
        md5: String::new(),
        title: format!("Sim Chart {}", ["A", "B", "C"][i]),
        subtitle: String::new(),
        artist: "bms-battle sim".to_string(),
        key_mode: "7k".to_string(),
        level: Some(5 + 3 * i as u32),
    })
}

fn chart_sha(index: usize) -> String {
    // Hash seed: stays "bmz-battle-sim-chart-" after the rename, or charts differ between
    // versions (docs/battle-rename.md 4.1).
    let digest = Sha256::digest(format!("bmz-battle-sim-chart-{index}").as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1_u64 << 53) as f64
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n.max(1)
    }
}

/// The arranged synthetic chart for `seed`: ascending by `(time_us, lane)`, lane 0 is the
/// scratch. Deterministic: the same `(seed, chart_index, song_duration)` gives the same notes.
pub fn build_layout(seed: u64, chart_index: usize, song_duration: Duration) -> Vec<LayoutNote> {
    let mut rng = SplitMix64(seed ^ (chart_index as u64).wrapping_mul(0xA24B_AED4_963E_E407));
    let song_us = i64::try_from(song_duration.as_micros()).unwrap_or(i64::MAX / 4).max(1);
    let lead = song_us / 30;
    let step = (song_us * 19 / 20 / NOTE_COUNT as i64).max(1);
    let mut busy_until = [0_i64; LANE_COUNT as usize];
    let mut notes = Vec::with_capacity(NOTE_COUNT);
    for i in 0..NOTE_COUNT {
        let time_us = lead + step * i as i64;
        let first = rng.below(u64::from(LANE_COUNT)) as usize;
        let lane = (0..LANE_COUNT as usize)
            .map(|k| (first + k) % LANE_COUNT as usize)
            .find(|&l| busy_until[l] <= time_us);
        let Some(lane) = lane else { continue };
        let is_ln = i % LN_EVERY == LN_EVERY / 2;
        let end_time_us = if is_ln { time_us + step * 3 } else { 0 };
        if is_ln {
            busy_until[lane] = end_time_us + step;
        }
        notes.push(LayoutNote {
            id: notes.len() as u32,
            time_us,
            lane: lane as u8,
            kind: u8::from(is_ln),
            end_time_us,
        });
    }
    notes
}

/// Seed of the unarranged sample chart the battle S-RANDOM is applied to.
const SRANDOM_SAMPLE_SEED: u64 = 0x5a17_c0de;

/// The synthetic chart `chart_index` laid out by the battle S-RANDOM for `lr2_seed`
/// (docs/battle.md 23.3): the sample chart (the layout of [`SRANDOM_SAMPLE_SEED`], taken as
/// the unarranged chart) with its key lanes (1..=7) arranged by the reference implementation and
/// the LR2 random sequence of `lr2_seed` (no `#RANDOM`). The scratch (lane 0) is not moved.
/// The positions are the times of the sample chart; the end of a long note is a position too.
pub fn build_battle_srandom_layout(
    lr2_seed: u32,
    chart_index: usize,
    song_duration: Duration,
) -> Vec<LayoutNote> {
    let mut notes = build_layout(SRANDOM_SAMPLE_SEED, chart_index, song_duration);
    let keys = LANE_COUNT - 1;
    let is_key = |note: &LayoutNote| (1..=keys).contains(&note.lane);
    let mut positions: Vec<i64> = notes
        .iter()
        .filter(|note| is_key(note))
        .flat_map(|note| [Some(note.time_us), (note.kind == 1).then_some(note.end_time_us)])
        .flatten()
        .collect();
    positions.sort_unstable();
    positions.dedup();
    let position_of = |time_us: i64| positions.binary_search(&time_us).unwrap_or(0);
    let mut groups: Vec<Vec<SrItem>> = vec![Vec::new(); positions.len()];
    let mut slots: Vec<Option<(usize, usize)>> = vec![None; notes.len()];
    for (index, note) in notes.iter().enumerate() {
        if !is_key(note) {
            continue;
        }
        let group = position_of(note.time_us);
        let kind = if note.kind == 1 {
            SrKind::Ln { end: position_of(note.end_time_us) }
        } else {
            SrKind::Single
        };
        slots[index] = Some((group, groups[group].len()));
        groups[group].push(SrItem { lane: note.lane, kind });
    }
    let mut rng = Lr2Mt19937::new(lr2_seed);
    let destinations = battle_srandom(&groups, keys, |n| rng.get_rand(n));
    for (note, slot) in notes.iter_mut().zip(&slots) {
        if let Some((group, item)) = *slot {
            note.lane = destinations[group][item];
        }
    }
    notes.sort_by_key(|note| (note.time_us, note.lane));
    notes
}

/// Runs the simulated player until the task is aborted (reconnects every second).
pub async fn run(opts: SimOptions) -> anyhow::Result<()> {
    run_with_stats(opts, Arc::new(SimStats::default())).await
}

/// Like [`run`], with counters shared with the caller.
pub async fn run_with_stats(opts: SimOptions, stats: Arc<SimStats>) -> anyhow::Result<()> {
    let url = format!("ws://127.0.0.1:{}/link", opts.port);
    loop {
        match tokio_tungstenite::connect_async(url.as_str()).await {
            Ok((ws, _)) => {
                stats.connections.fetch_add(1, Ordering::Relaxed);
                tracing::info!("sim {}: connected to {url}", opts.name);
                if let Err(err) = play_connection(ws, &opts, &stats).await {
                    tracing::info!("sim {}: connection ended: {err:#}", opts.name);
                }
            }
            Err(err) => tracing::debug!("sim {}: cannot connect to {url}: {err}", opts.name),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

struct Play {
    play_id: u64,
    notes: Vec<LayoutNote>,
    next: usize,
    /// Chart time zero. `None` while a held start waits for `release_start`.
    started: Option<Instant>,
    end_us: i64,
    seq: u64,
    codes: [u32; 5],
    ex: u32,
    combo: u32,
    max_combo: u32,
    gauge: f32,
    recent: VecDeque<(u8, i64)>,
    /// Judges by the leader's progress instead of by chart time (`--follow`).
    follow: bool,
}

struct Pending {
    due: Instant,
    sha: String,
    /// `start_chart { hold: true }`: its `request_id`.
    hold: Option<u64>,
    /// Chart time zero set by a `release_start` that arrived before the load finished.
    released: Option<Instant>,
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn send(
    sink: &mut futures_util::stream::SplitSink<Socket, Message>,
    event: &LinkEvent,
) -> anyhow::Result<()> {
    let text = serde_json::to_string(event)?;
    sink.send(Message::Text(text)).await.context("link closed")
}

async fn play_connection(ws: Socket, opts: &SimOptions, stats: &SimStats) -> anyhow::Result<()> {
    let (mut sink, mut stream) = ws.split();
    let all_charts = charts();
    let select_chart = all_charts[opts.chart_index % all_charts.len()].clone();
    let mut rng = SplitMix64(crate::random_u64());
    // `(seed, bms_random_seed, arrange, mirror)` of the latest `arm`.
    let mut armed: Option<(u64, u64, Option<String>, bool, Option<u32>)> = None;
    let mut pending: Option<Pending> = None;
    let mut play: Option<Play> = None;
    let mut back_to_select_at: Option<Instant> = None;
    let mut next_play_id = 0_u64;
    let mut ticker = tokio::time::interval(TICK_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let follower = opts.follow.then(|| Follower::spawn(opts.port));
    // Woken when the follower has read a new `state`, so the judges follow it at once instead of
    // at the next tick (docs/battle.md 21.4).
    let follow_wake = follower.as_ref().map(|f| f.wake.clone());
    let mut last_tick_at: Option<Instant> = None;
    let caps = opts.advertised_caps();
    let has_cap = |name: &str| caps.iter().any(|c| c == name);
    let hold_supported = has_cap(cap::START_HOLD);
    // Without `start_chart` the play is started by itself (docs/battle.md 16.3).
    let manual_start = !has_cap(cap::START_CHART);
    let mut manual_due = manual_start.then(|| Instant::now() + opts.start_after);
    send(
        &mut sink,
        &LinkEvent::Hello {
            protocol: PROTOCOL,
            app: if opts.engine == "lr2" { "openlr2" } else { "bmz-player" }.to_string(),
            version: format!("sim-{}", env!("CARGO_PKG_VERSION")),
            caps: caps.clone(),
            player_name: Some(opts.name.clone()).filter(|name| !name.is_empty()),
            engine: Some(opts.engine.clone()),
        },
    )
    .await?;
    if has_cap(cap::OPTIONS)
        && let Some(arrange) = &opts.arrange
    {
        send(&mut sink, &LinkEvent::Options { arrange: arrange.clone() }).await?;
    }
    if let Some(side) = opts.side.clone() {
        tokio::spawn(set_tool_side(opts.port, side));
    }
    send(&mut sink, &LinkEvent::Scene { scene: "select".to_string() }).await?;
    send(&mut sink, &LinkEvent::Select { chart: Some(select_chart.clone()) }).await?;

    loop {
        tokio::select! {
            incoming = stream.next() => {
                let Some(incoming) = incoming else { return Ok(()) };
                let text = match incoming.context("link error")? {
                    Message::Text(text) => text,
                    Message::Close(_) => return Ok(()),
                    _ => continue,
                };
                let Ok(command) = serde_json::from_str::<LinkCommand>(&text) else { continue };
                match command {
                    LinkCommand::Arm { seed, bms_random_seed, arrange, mirror, opponent, lr2_seed } => {
                        // Only a player that advertised `arm_lr2` reads `lr2_seed`.
                        let lr2_seed = lr2_seed.filter(|_| has_cap(cap::ARM_LR2));
                        tracing::info!(
                            "sim {}: arm seed={seed} lr2_seed={lr2_seed:?} arrange={arrange:?} mirror={mirror}",
                            opts.name
                        );
                        if let Ok(mut last) = stats.last_arm.lock() {
                            *last = Some((seed, bms_random_seed));
                        }
                        if let Ok(mut last) = stats.last_arm_lr2.lock() {
                            *last = lr2_seed;
                        }
                        if let Ok(mut last) = stats.last_arm_arrange.lock() {
                            last.clone_from(&arrange);
                        }
                        if let Ok(mut last) = stats.last_arm_layout.lock() {
                            *last = Some((mirror, opponent));
                        }
                        // Only a player that advertised `arm_mirror` can mirror.
                        armed = Some((
                            seed,
                            bms_random_seed,
                            arrange,
                            mirror && has_cap(cap::ARM_MIRROR),
                            lr2_seed,
                        ));
                    }
                    LinkCommand::Disarm => armed = None,
                    LinkCommand::QueryChart { request_id, sha256, .. } => {
                        send(&mut sink, &LinkEvent::ChartStatus {
                            request_id,
                            sha256,
                            available: true,
                        })
                        .await?;
                    }
                    LinkCommand::ReleaseStart { lead_ms } => {
                        let at = Instant::now() + Duration::from_millis(u64::from(lead_ms.clamp(500, 5000)));
                        if let Some(p) = play.as_mut().filter(|p| p.started.is_none()) {
                            p.started = Some(at);
                        } else if let Some(p) = pending.as_mut() {
                            p.released = Some(at);
                        }
                    }
                    LinkCommand::StartChart { request_id, sha256, hold, .. } => {
                        stats.start_charts.fetch_add(1, Ordering::Relaxed);
                        let busy = play.is_some() || pending.is_some();
                        send(&mut sink, &LinkEvent::StartResult {
                            request_id,
                            ok: !busy,
                            error: busy.then(|| "busy".to_string()),
                        })
                        .await?;
                        if !busy {
                            send(&mut sink, &LinkEvent::Scene { scene: "decide".to_string() })
                                .await?;
                            pending = Some(Pending {
                                due: Instant::now() + opts.start_delay,
                                sha: sha256,
                                hold: (hold && hold_supported).then_some(request_id),
                                released: None,
                            });
                        }
                    }
                    LinkCommand::OpponentBegin { name, total_notes, .. } => {
                        stats.opponent_begins.fetch_add(1, Ordering::Relaxed);
                        tracing::info!("sim {}: opponent_begin {name} ({total_notes} notes)", opts.name);
                    }
                    LinkCommand::OpponentJudges { start_index, codes, seat } => {
                        // The judges of an arena player are counted apart from a 1v1 opponent's.
                        let counter = if seat.is_some() {
                            &stats.arena_codes
                        } else {
                            &stats.opponent_codes
                        };
                        counter.fetch_add(codes.len() as u64, Ordering::Relaxed);
                        tracing::debug!(
                            "sim {}: opponent_judges from {start_index} ({} codes, seat {seat:?})",
                            opts.name,
                            codes.len()
                        );
                    }
                    LinkCommand::OpponentEvents { events } => {
                        stats.opponent_events.fetch_add(events.len() as u64, Ordering::Relaxed);
                    }
                    LinkCommand::OpponentResult { seat, .. } => {
                        let counter = if seat.is_some() {
                            &stats.arena_results
                        } else {
                            &stats.opponent_results
                        };
                        counter.fetch_add(1, Ordering::Relaxed);
                    }
                    LinkCommand::ArenaBegin { self_seat, self_name, players } => {
                        stats.arena_begins.fetch_add(1, Ordering::Relaxed);
                        if let Ok(mut seats) = stats.arena_players.lock() {
                            *seats = players.iter().map(|player| player.seat).collect();
                        }
                        tracing::info!(
                            "sim {}: arena_begin seat {self_seat} as {self_name} against {} players",
                            opts.name,
                            players.len()
                        );
                    }
                    LinkCommand::ArenaPlayerLeft { seat } => {
                        stats.arena_lefts.fetch_add(1, Ordering::Relaxed);
                        tracing::info!("sim {}: arena_player_left {seat}", opts.name);
                    }
                    LinkCommand::ArenaPlayerRestart { seat } => {
                        stats.arena_restarts.fetch_add(1, Ordering::Relaxed);
                        tracing::info!("sim {}: arena_player_restart {seat}", opts.name);
                    }
                    LinkCommand::ArenaEnd => {
                        stats.arena_ends.fetch_add(1, Ordering::Relaxed);
                        tracing::info!("sim {}: arena_end", opts.name);
                    }
                    LinkCommand::OpponentGauge { .. } => {
                        stats.opponent_gauges.fetch_add(1, Ordering::Relaxed);
                    }
                    LinkCommand::OpponentEnd => {
                        stats.opponent_ends.fetch_add(1, Ordering::Relaxed);
                        tracing::info!("sim {}: opponent_end", opts.name);
                    }
                    LinkCommand::Hello { .. } | LinkCommand::Unknown => {}
                }
            }
            _ = next_wake(&mut ticker, follow_wake.as_deref()) => {
                let now = Instant::now();
                if manual_due.is_some_and(|at| now >= at) && play.is_none() && pending.is_none() {
                    manual_due = None;
                    pending = Some(Pending {
                        due: now,
                        sha: select_chart.sha256.clone(),
                        hold: None,
                        released: None,
                    });
                }
                // `--follow`: the leader's progress as the tool's `/ui` shows it.
                let leader_now = follower.as_ref().and_then(|f| f.leader());
                let leader_total = leader_now.as_ref().map(|l| l.total_notes).filter(|n| *n > 0);
                // The play waits for the leader's `total_notes`, for up to `FOLLOW_WAIT`.
                if let Some(p) = pending.take_if(|p| {
                    now >= p.due
                        && (follower.is_none() || leader_total.is_some() || now >= p.due + FOLLOW_WAIT)
                }) {
                    {
                        let follow_total = if follower.is_some() { leader_total } else { None };
                        let following = follow_total.is_some();
                        next_play_id += 1;
                        let info = chart_by_sha(&all_charts, &p.sha);
                        // With an LR2 seed the layout depends on it alone (the sim's layout is
                        // synthetic, but equal LR2 seeds give equal layouts whatever the engine).
                        let (seed, arrange, is_armed, mirror, lr2_seed) = match &armed {
                            Some((_, _, arrange, mirror, Some(lr2_seed))) => {
                                (u64::from(*lr2_seed), arrange.clone(), true, *mirror, Some(*lr2_seed))
                            }
                            Some((seed, _, arrange, mirror, None)) => {
                                (*seed, arrange.clone(), true, *mirror, None)
                            }
                            None => (rng.next_u64() & ((1 << 48) - 1), None, false, false, None),
                        };
                        let arrange = arrange.or_else(|| opts.arrange.clone());
                        let index = all_charts.iter().position(|c| c.sha256 == info.sha256).unwrap_or(0);
                        // The battle S-RANDOM needs the LR2 seed, `arrange` s-random and a player
                        // that can lay it out (docs/battle.md 23.3).
                        let battle_srandom_seed = lr2_seed.filter(|_| {
                            arrange.as_deref() == Some("s-random")
                                && has_cap(cap::ARM_LR2_SRANDOM)
                        });
                        let mut notes = match battle_srandom_seed {
                            Some(lr2_seed) => {
                                build_battle_srandom_layout(lr2_seed, index, opts.song_duration)
                            }
                            None => build_layout(seed, index, opts.song_duration),
                        };
                        if let Some(total) = follow_total {
                            fit_notes(&mut notes, total as usize);
                        }
                        if mirror {
                            mirror_keys(&mut notes);
                        }
                        if opts.engine == "lr2" {
                            renumber_lr2(&mut notes);
                        }
                        let mut start = make_play_start(next_play_id, info, notes.clone(), seed, is_armed, arrange);
                        start.mirror = mirror;
                        start.lr2_seed = lr2_seed;
                        tracing::info!(
                            "sim {}: play_start armed={} lr2_seed={:?} mirror={} lane_hash={:?}",
                            opts.name,
                            start.armed,
                            start.lr2_seed,
                            start.mirror,
                            start.lane_hash
                        );
                        if let Ok(mut seeds) = stats.lr2_seeds.lock() {
                            seeds.push(lr2_seed);
                        }
                        if let Ok(mut hashes) = stats.layout_hashes.lock() {
                            hashes.push(start.layout_hash.clone());
                        }
                        stats.plays_started.fetch_add(1, Ordering::Relaxed);
                        let end_us = start.end_time_us;
                        send(&mut sink, &LinkEvent::Scene { scene: "play".to_string() }).await?;
                        send(&mut sink, &LinkEvent::PlayStart(start)).await?;
                        if let Some(request_id) = p.hold {
                            send(&mut sink, &LinkEvent::StartReady { request_id }).await?;
                        }
                        play = Some(Play {
                            play_id: next_play_id,
                            notes,
                            next: 0,
                            started: if p.hold.is_some() { p.released } else { Some(now) },
                            end_us,
                            seq: 0,
                            codes: [0; 5],
                            ex: 0,
                            combo: 0,
                            max_combo: 0,
                            gauge: 20.0,
                            recent: VecDeque::new(),
                            follow: following,
                        });
                    }
                }
                let mut finished = false;
                if let Some(p) = play.as_mut().filter(|p| p.started.is_some()) {
                    let started = p.started.unwrap_or(now);
                    // Negative while the lead to chart time zero runs.
                    let elapsed_us = match now.checked_duration_since(started) {
                        Some(d) => i64::try_from(d.as_micros()).unwrap_or(i64::MAX),
                        None => -i64::try_from((started - now).as_micros()).unwrap_or(i64::MAX),
                    };
                    // A tool whose `/ui` stays unreachable cannot lead: go on by chart time.
                    if p.follow && follower.as_ref().is_some_and(|f| f.offline_for(now) >= FOLLOW_WAIT) {
                        p.follow = false;
                    }
                    let events = if p.follow {
                        advance_follow(p, leader_now.as_ref(), opts.skill, &mut rng)
                    } else {
                        advance(p, elapsed_us, opts.skill, &mut rng)
                    };
                    if !events.is_empty() {
                        send(&mut sink, &LinkEvent::Judges { play_id: p.play_id, events }).await?;
                    }
                    if (p.follow && p.next >= p.notes.len()) || (!p.follow && elapsed_us >= p.end_us) {
                        finished = true;
                    } else {
                      // A follower wakes up on every `state`; the `tick` still goes out at its own pace.
                      if follower.is_none()
                        || last_tick_at.is_none_or(|at| now.saturating_duration_since(at) >= TICK_MIN_GAP)
                      {
                        last_tick_at = Some(now);
                        let tick = Tick {
                            play_id: p.play_id,
                            time_us: elapsed_us,
                            ex: p.ex,
                            combo: p.combo,
                            max_combo: p.max_combo,
                            past_notes: p.next as u32,
                            gauge: p.gauge,
                            keys: keys_mask(p, elapsed_us),
                            gauge_type: Some("Normal".to_string()),
                        };
                        send(&mut sink, &LinkEvent::Tick(tick)).await?;
                      }
                    }
                }
                if finished && let Some(p) = play.take() {
                    {
                        send(&mut sink, &LinkEvent::PlayEnd {
                            play_id: p.play_id,
                            reason: "finished".to_string(),
                        })
                        .await?;
                        send(&mut sink, &LinkEvent::Result(make_result(&p))).await?;
                        send(&mut sink, &LinkEvent::Scene { scene: "result".to_string() }).await?;
                        stats.plays_finished.fetch_add(1, Ordering::Relaxed);
                        back_to_select_at = Some(now + Duration::from_millis(200));
                        if manual_start {
                            manual_due = Some(now + opts.start_after);
                        }
                    }
                }
                if back_to_select_at.is_some_and(|t| now >= t) {
                    back_to_select_at = None;
                    send(&mut sink, &LinkEvent::Scene { scene: "select".to_string() }).await?;
                    send(&mut sink, &LinkEvent::Select { chart: Some(select_chart.clone()) })
                        .await?;
                }
            }
        }
    }
}

fn chart_by_sha(all: &[ChartInfo; 3], sha: &str) -> ChartInfo {
    all.iter().find(|c| c.sha256.eq_ignore_ascii_case(sha)).cloned().unwrap_or_else(|| ChartInfo {
        sha256: sha.to_string(),
        title: "Sim Unknown".to_string(),
        artist: "bms-battle sim".to_string(),
        key_mode: "7k".to_string(),
        ..ChartInfo::default()
    })
}

fn make_play_start(
    play_id: u64,
    chart: ChartInfo,
    notes: Vec<LayoutNote>,
    seed: u64,
    armed: bool,
    arrange: Option<String>,
) -> PlayStart {
    let end_time_us = notes
        .iter()
        .map(|n| n.time_us.max(n.end_time_us))
        .max()
        .unwrap_or(0)
        .saturating_add(500_000);
    PlayStart {
        play_id,
        chart,
        total_notes: notes.len() as u32,
        arrange: arrange.unwrap_or_else(|| "off".to_string()),
        arrange_2p: "off".to_string(),
        double_option: "off".to_string(),
        seed,
        armed,
        ln_policy: "ln".to_string(),
        rule_mode: "normal".to_string(),
        gauge: "normal".to_string(),
        end_time_us,
        lane_count: LANE_COUNT,
        scratch_lanes: vec![0],
        layout_hash: layout_hash(&notes),
        lane_hash: Some(lane_hash(&notes)),
        time_offset_us: None,
        mirror: false,
        lr2_seed: None,
        notes,
    }
}

/// Reflects the 7 key lanes left to right (lane k becomes 8 - k); the scratch (lane 0) stays
/// (docs/battle.md 17.6). The notes stay in `(time, lane)` order.
pub fn mirror_keys(notes: &mut [LayoutNote]) {
    for note in notes.iter_mut() {
        if (1..LANE_COUNT).contains(&note.lane) {
            note.lane = LANE_COUNT - note.lane;
        }
    }
    notes.sort_by_key(|note| (note.time_us, note.lane));
}

/// Puts the tool on `side` through its `/ui` (once; failures are ignored).
async fn set_tool_side(port: u16, side: String) {
    let url = format!("ws://127.0.0.1:{port}/ui");
    let Ok((mut ws, _)) = tokio_tungstenite::connect_async(url.as_str()).await else { return };
    let command = serde_json::json!({ "type": "set_config", "side": side });
    let _ = ws.send(Message::Text(command.to_string())).await;
    // Give the tool time to read the command before the socket closes.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let _ = ws.close(None).await;
}

/// LR2-like note numbers: "sequence within the lane x 100 + lane" (differs from BMZ's, which
/// numbers the notes in time order; docs/battle.md 16.3).
pub fn renumber_lr2(notes: &mut [LayoutNote]) {
    let mut counts = [0_u32; 256];
    for note in notes.iter_mut() {
        let lane = usize::from(note.lane);
        note.id = counts[lane] * 100 + u32::from(note.lane);
        counts[lane] += 1;
    }
}

/// Judges every note whose time has come and returns the new events.
fn advance(play: &mut Play, elapsed_us: i64, skill: f32, rng: &mut SplitMix64) -> Vec<JudgeEvent> {
    let mut events = Vec::new();
    while let Some(note) = play.notes.get(play.next).copied() {
        if note.time_us > elapsed_us {
            break;
        }
        let (code, delta_us) = roll_judge(skill, rng);
        events.push(emit_judge(play, note, code, delta_us));
    }
    events
}

/// Judges the next note with `code` and updates the play's counters.
fn emit_judge(play: &mut Play, note: LayoutNote, code: u8, delta_us: i64) -> JudgeEvent {
    play.next += 1;
    play.seq += 1;
    let side = match delta_us.cmp(&0) {
        std::cmp::Ordering::Less => 1,
        std::cmp::Ordering::Greater => 2,
        std::cmp::Ordering::Equal => 0,
    };
    let event = JudgeEvent {
        seq: play.seq,
        time_us: note.time_us + delta_us,
        lane: note.lane,
        judge: code,
        side,
        delta_us,
        advances: true,
        note_id: Some(note.id),
    };
    play.codes[usize::from(code)] += 1;
    match code {
        0 => play.ex += 2,
        1 => play.ex += 1,
        _ => {}
    }
    if code <= 2 {
        play.combo += 1;
        play.max_combo = play.max_combo.max(play.combo);
    } else {
        play.combo = 0;
    }
    play.gauge = (play.gauge
        + match code {
            0 => 0.3,
            1 => 0.2,
            2 => 0.05,
            3 => -2.0,
            _ => -4.0,
        })
    .clamp(0.0, 100.0);
    if code <= 2 {
        play.recent.push_back((note.lane, note.time_us));
        while play.recent.len() > 16 {
            play.recent.pop_front();
        }
    }
    event
}

/// `--follow`: judges as many notes as the leader has passed (never more), by `--skill`. When
/// the leader is final, the notes it did not reach are missed (docs/battle.md 6.5).
fn advance_follow(
    play: &mut Play,
    leader: Option<&Leader>,
    skill: f32,
    rng: &mut SplitMix64,
) -> Vec<JudgeEvent> {
    let mut events = Vec::new();
    let Some(leader) = leader else { return events };
    let reach = (leader.past_notes as usize).min(play.notes.len());
    while play.next < reach {
        let note = play.notes[play.next];
        let (code, delta_us) = roll_judge(skill, rng);
        events.push(emit_judge(play, note, code, delta_us));
    }
    if leader.is_final {
        while let Some(note) = play.notes.get(play.next).copied() {
            events.push(emit_judge(play, note, 4, 0));
        }
    }
    events
}

/// Makes `notes` exactly `count` notes: the first ones, or more notes after the last (the 7 key
/// lanes in turn) when the synthetic chart is shorter than the leader's.
fn fit_notes(notes: &mut Vec<LayoutNote>, count: usize) {
    notes.truncate(count);
    let step = match notes.as_slice() {
        [.., a, b] => (b.time_us - a.time_us).max(1),
        _ => 100_000,
    };
    while notes.len() < count {
        let index = notes.len();
        let time_us = notes.last().map_or(step, |n| n.time_us.max(n.end_time_us) + step);
        notes.push(LayoutNote {
            id: index as u32,
            time_us,
            lane: (index % usize::from(LANE_COUNT - 1)) as u8 + 1,
            kind: 0,
            end_time_us: 0,
        });
    }
}

/// How far the leader has got (docs/battle.md 6.5, `--follow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Leader {
    pub past_notes: u32,
    /// 0 while the leader's `play_start` has not arrived.
    pub total_notes: u32,
    /// The leader's play is final (finished, quit or left).
    pub is_final: bool,
}

/// The leader in a `state` of the tool's `/ui`: in an arena room the player with the smallest
/// seat but the own one (`room.round.players`), in a 1v1 room the opponent (`room.round.peer`).
/// `None` when there is nobody to follow yet.
pub fn leader_from_state(state: &serde_json::Value) -> Option<Leader> {
    let room = &state["room"];
    let round = &room["round"];
    let side = if room["arena"].is_object() {
        let me = room["arena"]["me"].as_u64();
        round["players"]
            .as_array()?
            .iter()
            .filter(|player| player["seat"].as_u64() != me)
            .min_by_key(|player| player["seat"].as_u64().unwrap_or(u64::MAX))?
    } else if round["peer"].is_object() {
        &round["peer"]
    } else {
        return None;
    };
    let number = |key: &str| side[key].as_u64().and_then(|n| u32::try_from(n).ok());
    Some(Leader {
        past_notes: number("past_notes")?,
        total_notes: number("total_notes")?,
        is_final: side["final"].as_bool().unwrap_or(false),
    })
}

/// How long the leader is waited for: before the `play_start`, and while the tool's `/ui` is
/// out of reach.
const FOLLOW_WAIT: Duration = Duration::from_secs(10);

struct FollowState {
    leader: Option<Leader>,
    /// Since when the `/ui` has not been reachable.
    offline_since: Option<Instant>,
}

/// Reads the leader from the tool's `/ui` in the background (`--follow`).
struct Follower {
    shared: Arc<Mutex<FollowState>>,
    /// Notified after every `state` that was read.
    wake: Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Follower {
    fn spawn(port: u16) -> Self {
        let shared =
            Arc::new(Mutex::new(FollowState { leader: None, offline_since: Some(Instant::now()) }));
        let wake = Arc::new(tokio::sync::Notify::new());
        let task = tokio::spawn(follow_ui(port, shared.clone(), wake.clone()));
        Self { shared, wake, task }
    }

    fn leader(&self) -> Option<Leader> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner).leader
    }

    fn offline_for(&self, now: Instant) -> Duration {
        let state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        state.offline_since.map_or(Duration::ZERO, |since| now.saturating_duration_since(since))
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A `/ui` connection that keeps `shared` up to date and reconnects every second. It only
/// reads; the tool accepts a client without an `Origin` header.
async fn follow_ui(port: u16, shared: Arc<Mutex<FollowState>>, wake: Arc<tokio::sync::Notify>) {
    let url = format!("ws://127.0.0.1:{port}/ui");
    loop {
        if let Ok((mut ws, _)) = tokio_tungstenite::connect_async(url.as_str()).await {
            while let Some(Ok(message)) = ws.next().await {
                let Message::Text(text) = message else { continue };
                let Ok(state) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
                if state["type"] != "state" {
                    continue;
                }
                let mut shared = shared.lock().unwrap_or_else(PoisonError::into_inner);
                shared.leader = leader_from_state(&state);
                shared.offline_since = None;
                drop(shared);
                wake.notify_one();
            }
        }
        {
            let mut shared = shared.lock().unwrap_or_else(PoisonError::into_inner);
            shared.offline_since.get_or_insert_with(Instant::now);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Waits for the next `ticker` tick, and with `--follow` also for the follower to have read a
/// new `state`.
async fn next_wake(ticker: &mut tokio::time::Interval, wake: Option<&tokio::sync::Notify>) {
    match wake {
        Some(wake) => tokio::select! {
            _ = ticker.tick() => {}
            _ = wake.notified() => {}
        },
        None => {
            ticker.tick().await;
        }
    }
}

/// Judge code and signed delta for one note (skill 1.0 gives only PGREAT).
fn roll_judge(skill: f32, rng: &mut SplitMix64) -> (u8, i64) {
    let miss = f64::from((1.0 - skill).clamp(0.0, 1.0));
    let r = rng.unit();
    let sign = if rng.below(2) == 0 { -1 } else { 1 };
    let ms = |lo: u64, hi: u64, rng: &mut SplitMix64| (lo + rng.below(hi - lo + 1)) as i64 * 1000;
    let mut edge = 0.10 * miss;
    if r < edge {
        return (4, 0);
    }
    edge += 0.05 * miss;
    if r < edge {
        return (3, sign * ms(101, 150, rng));
    }
    edge += 0.20 * miss;
    if r < edge {
        return (2, sign * ms(41, 100, rng));
    }
    edge += 0.35 * miss;
    if r < edge {
        return (1, sign * ms(17, 40, rng));
    }
    (0, sign * ms(0, 16, rng))
}

fn keys_mask(play: &Play, elapsed_us: i64) -> u32 {
    play.recent
        .iter()
        .filter(|(_, time)| elapsed_us - time < 80_000)
        .fold(0, |mask, (lane, _)| mask | (1_u32 << u32::from(*lane)))
}

fn make_result(play: &Play) -> PlayResult {
    let total = play.notes.len() as f32;
    PlayResult {
        play_id: play.play_id,
        ex: play.ex,
        max_combo: play.max_combo,
        bp: play.codes[3] + play.codes[4],
        counts: [play.codes[0], play.codes[1], play.codes[2], play.codes[3], play.codes[4], 0],
        clear: if play.gauge >= 80.0 { 5 } else { 1 },
        gauge: play.gauge,
        score_rate: if total > 0.0 { play.ex as f32 / (total * 2.0) * 100.0 } else { 0.0 },
    }
}
#[cfg(test)]
mod follow_tests {
    use super::*;
    use serde_json::json;

    fn play(notes: usize) -> Play {
        Play {
            play_id: 1,
            notes: (0..notes)
                .map(|i| LayoutNote {
                    id: i as u32,
                    time_us: 1000 * i as i64,
                    lane: 1,
                    kind: 0,
                    end_time_us: 0,
                })
                .collect(),
            next: 0,
            started: None,
            end_us: 0,
            seq: 0,
            codes: [0; 5],
            ex: 0,
            combo: 0,
            max_combo: 0,
            gauge: 20.0,
            recent: VecDeque::new(),
            follow: true,
        }
    }

    #[test]
    fn the_leader_of_an_arena_is_the_smallest_other_seat() {
        let state = json!({"type": "state", "room": {
            "arena": {"capacity": 4, "me": 1, "host": 1},
            "round": {"players": [
                {"seat": 1, "past_notes": 9, "total_notes": 100, "final": false},
                {"seat": 4, "past_notes": 40, "total_notes": 100, "final": false},
                {"seat": 3, "past_notes": 12, "total_notes": 100, "final": true}]}}});
        assert_eq!(
            leader_from_state(&state),
            Some(Leader { past_notes: 12, total_notes: 100, is_final: true })
        );
        // Without players yet, or without a room, there is nobody to follow.
        let idle = json!({"room": {"arena": {"me": 1}, "round": {"players": []}}});
        assert_eq!(leader_from_state(&idle), None);
        assert_eq!(leader_from_state(&json!({"room": null})), None);
    }

    #[test]
    fn the_leader_of_a_duel_is_the_peer() {
        let state = json!({"room": {"round": {
            "me": {"past_notes": 1, "total_notes": 5, "final": false},
            "peer": {"past_notes": 7, "total_notes": 50, "final": false}}}});
        assert_eq!(
            leader_from_state(&state),
            Some(Leader { past_notes: 7, total_notes: 50, is_final: false })
        );
    }

    #[test]
    fn a_follower_never_passes_the_leader_and_misses_the_rest_when_it_is_final() {
        let mut rng = SplitMix64(7);
        let mut p = play(10);
        let lead = |past, is_final| Leader { past_notes: past, total_notes: 10, is_final };
        assert!(advance_follow(&mut p, None, 1.0, &mut rng).is_empty());
        assert_eq!(advance_follow(&mut p, Some(&lead(3, false)), 1.0, &mut rng).len(), 3);
        assert_eq!(p.next, 3);
        // The leader going back (a retry) gives nothing new.
        assert!(advance_follow(&mut p, Some(&lead(1, false)), 1.0, &mut rng).is_empty());
        assert_eq!(advance_follow(&mut p, Some(&lead(5, false)), 1.0, &mut rng).len(), 2);
        let rest = advance_follow(&mut p, Some(&lead(5, true)), 1.0, &mut rng);
        assert_eq!(rest.len(), 5);
        assert!(rest.iter().all(|e| e.judge == 4));
        assert_eq!(p.next, 10);
        // The first five were PGREATs at skill 1.0.
        assert_eq!(p.ex, 10);
    }

    #[test]
    fn the_notes_are_fitted_to_the_leaders_count() {
        let mut notes = build_layout(1, 0, Duration::from_secs(10));
        let before = notes.len();
        fit_notes(&mut notes, 50);
        assert_eq!(notes.len(), 50);
        assert!(notes.windows(2).all(|w| w[0].time_us <= w[1].time_us));
        fit_notes(&mut notes, before + 20);
        assert_eq!(notes.len(), before + 20);
        assert!(notes.windows(2).all(|w| w[0].time_us <= w[1].time_us));
    }
}
